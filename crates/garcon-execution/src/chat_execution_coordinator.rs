//! Wires process-local ownership, admission, and queue delivery through ports.
//! The server's LocalSet owns execution work. Assembly supplies committed
//! terminals through the subscription port and queues per-chat lifecycle
//! events after transcript publication.
//! Chat commands use [`ChatExecutionCommands`], read-only consumers use
//! [`ChatExecutionQueries`], and shutdown calls the coordinator directly.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    error::Error,
    future::{Future, ready},
    pin::Pin,
    rc::{Rc, Weak},
    task::{Context, Poll, Waker},
};

use async_trait::async_trait;
use futures::future::{FutureExt, LocalBoxFuture, Shared};
use garcon_base::{
    domain_error::DomainError,
    errors::{DiagnosticError, ErrorInput, ErrorMetadata, error_metadata},
    event_loop::microtask_hop,
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    log::{Logger, ScopedLogger, create_logger},
    panic_containment::{
        PanicReport, contain_future, contain_sync, defer, spawn_contained, test_fault,
    },
    subscription::Subscription,
    unhandled_rejection_policy::UnhandledRejectionPolicy,
};
use garcon_contract::{
    agents::AgentExecutionPolicy,
    chat_stop::{ChatStopIntent, ChatStopOutcome, is_stop_satisfied},
    error_codes::ErrorCode,
    queue_state::AutomaticQueuePauseKind,
};
use garcon_interface::execution::AgentExecutionAdmission;
use garcon_js::clock::Clock;
use indexmap::IndexMap;
use tokio::sync::{oneshot, watch};

use crate::{
    accepted_input_handler::{
        AcceptedInputCoordinator, AcceptedInputDeps, AcceptedInputHandler, AcceptedSteerDelivery,
        aggregate_failure,
    },
    accepted_input_transcript::{AcceptedInputTranscript, AcceptedInputTranscriptPort},
    chat_execution_control_operations::{
        ChatExecutionControlOperations, ChatExecutionControlOperationsHost,
        QueueEntryMutationResult, QueueMoveResult, read_execution_control,
    },
    chat_execution_control_repository::ChatExecutionControlRepository,
    chat_execution_control_transitions::{
        DeleteQueueEntryInput, FailurePauseCause, MoveQueueEntryInput, QueueCommandIdentity,
        QueueEntryInput, ReplaceQueueEntryInput,
    },
    control_input_delivery::{
        ControlInputDelivery, ControlInputDeliveryOptions, ControlInputSignal, ControlRunReserved,
    },
    control_state::{
        StoredChatExecutionControlState, StoredControlInputEntry, StoredQueueEntryStatus,
        has_pending_turn_input,
    },
    execution_attempt::QueueExecutionAttempt,
    execution_errors::{
        chat_not_found_error, control_input_blocked_error, server_shutting_down_error,
    },
    execution_ownership::{AdmissionAbortReason, ExecutionOwnership},
    queue_drainer::{
        QueueDispatchCallbacks, QueueDispatchDeps, QueueDrainOptionsResolver, QueueDrainer,
    },
    queued_steer_delivery::{
        QueuedSteerContent, QueuedSteerDelivery, QueuedSteerDeliveryOptions, QueuedSteerHost,
    },
    session_types::RunAgentTurnOptions,
    steer_input_delivery::{SteerInputDelivery, SteerInputDeliveryHost, SteerInputDeliveryOptions},
    turn_finalization_tracker::QueuedTurnFinalization,
    turn_identity::{TurnCommandType, TurnIdentity},
    turn_terminal_settlement::{
        AgentTurnSettlementOutcome, InterruptAgentTurnHost, TerminalProjection,
        TerminalSettlementDependencies, TerminalSettlementHost, TurnEventMetadata,
        WorkingDirectorySettlement, WorkingDirectorySettlementPort, interrupt_agent_turn_at_marker,
        interruption_reason, settle_agent_turn_with_return,
    },
    types::*,
};

#[async_trait(?Send)]
pub trait ChatExecutionCoordinatorHost {
    fn chat_exists(&self, chat_id: &str) -> bool;
    fn can_dispatch(&self, chat_id: &str) -> bool;
    async fn wait_for_transcript_commit_dispatch(&self, _chat_id: &str) {}
    async fn wait_for_terminal_enqueue(&self, _chat_id: &str, _run_id: &str) {}
    fn is_control_input_view_current(
        &self,
        chat_id: &str,
        view_id: &str,
    ) -> ExecutionOperationResult<bool>;
    fn execution_policy(&self, _chat_id: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        Ok(AgentExecutionPolicy::Conversation)
    }
    fn unsettled_queue_receipt_keys(&self, _chat_id: &str) -> HashSet<String> {
        HashSet::new()
    }
    fn append_control_receipt(
        &self,
        _chat_id: &str,
        _entry: &StoredControlInputEntry,
    ) -> ExecutionOperationResult<()> {
        Ok(())
    }
    async fn resolve_steer_content(
        &self,
        input: QueuedSteerContent<'_>,
    ) -> ExecutionOperationResult<String> {
        Ok(input.content.into())
    }
}

pub struct ChatExecutionCoordinatorOptions {
    pub host: Rc<dyn ChatExecutionCoordinatorHost>,
    pub working_directory_settlement: Option<Rc<dyn WorkingDirectorySettlementPort>>,
    pub project_admission: Rc<dyn ProjectAdmissionPort>,
    pub attachment_admission: Rc<dyn QueuedAttachmentAdmissionPort>,
    pub selection_admission_lock: Rc<KeyedLock>,
    pub unhandled_rejections: Rc<UnhandledRejectionPolicy>,
}

pub struct ChatExecutionCoordinatorDeps {
    pub turn_runner: Rc<dyn AgentTurnRunnerPort>,
    pub input_transcript: Rc<dyn AcceptedInputTranscriptPort>,
    pub get_drain_options: Rc<QueueDrainOptionsResolver>,
    pub controls: Rc<dyn ChatExecutionControlRepository>,
    pub options: ChatExecutionCoordinatorOptions,
}

pub struct ChatExecutionDispatchDeps {
    pub turn_runner: Rc<dyn AgentTurnRunnerPort>,
    pub input_transcript: Rc<dyn AcceptedInputTranscriptPort>,
    pub get_drain_options: Rc<QueueDrainOptionsResolver>,
    pub options: ChatExecutionCoordinatorOptions,
}

pub type RunEndedCommittedCallback = dyn Fn(&str, &str);
pub type RunEndedCommittedListener = Rc<RunEndedCommittedCallback>;

pub trait RunEndedCommittedSource {
    fn subscribe_run_ended_committed(&self, listener: RunEndedCommittedListener) -> Subscription;
}

impl RunEndedCommittedSource for garcon_ledger::service::TranscriptLedgerService {
    fn subscribe_run_ended_committed(&self, listener: RunEndedCommittedListener) -> Subscription {
        Self::subscribe_run_ended_committed(
            self,
            Rc::new(move |run| {
                listener(&run.chat_id, &run.run_id);
                Ok(())
            }),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProcessingInvalidation {
    StateChanged,
    DirectTurnReserved,
    TerminalReleased,
}

enum CoordinatorEvent<'a> {
    ExecutionControlUpdated(&'a str, &'a StoredChatExecutionControlState),
    SessionStopped(
        &'a str,
        ChatStopOutcome,
        ChatStopIntent,
        Option<&'a TurnIdentity>,
    ),
    StopAtMarker(
        &'a str,
        ChatStopIntent,
        Option<&'a TurnIdentity>,
        &'a StopPublication,
    ),
    ChatIdle(&'a str),
    ProjectUnavailable(&'a str, &'a DomainError),
    TurnFailed(&'a str, &'a str, &'a RunAgentTurnOptions),
    TurnSettled(&'a str, &'a TurnIdentity),
    ProcessingInvalidated(&'a str, ProcessingInvalidation),
    InputAccepted(&'a str, Option<&'a str>),
    TurnStarted(&'a str, &'a str),
}

pub type StopPublication = Shared<LocalBoxFuture<'static, ChatStopOutcome>>;

type Listener = dyn for<'a> Fn(CoordinatorEvent<'a>) -> ExecutionOperationResult<()>;

impl Copy for CoordinatorEvent<'_> {}
impl Clone for CoordinatorEvent<'_> {
    fn clone(&self) -> Self {
        *self
    }
}

struct TrackedTask<T: Clone> {
    done: watch::Sender<Option<Result<T, AdmissionAbortReason>>>,
    waiters: Cell<usize>,
}

impl<T: Clone> TrackedTask<T> {
    fn new() -> Self {
        Self {
            done: watch::Sender::new(None),
            waiters: Cell::new(0),
        }
    }

    async fn wait(&self) -> ExecutionOperationResult<T> {
        struct Waiting<'a>(&'a Cell<usize>);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        self.waiters.set(self.waiters.get() + 1);
        let waiting = Waiting(&self.waiters);
        let mut receiver = self.done.subscribe();
        // INFALLIBLE: the waiter retains the sender and waits only for a completed result.
        let result = receiver
            .wait_for(Option::is_some)
            .await
            .expect("tracked task sender remains alive")
            .clone()
            .expect("tracked task completed");
        drop(waiting);
        result.map_err(shared_error)
    }
}

struct TrackedTaskGuard<T: Clone, F: FnOnce(&Rc<TrackedTask<T>>)> {
    tracked: Rc<TrackedTask<T>>,
    remove: Option<F>,
    settled: bool,
}

impl<T: Clone, F: FnOnce(&Rc<TrackedTask<T>>)> TrackedTaskGuard<T, F> {
    fn new(tracked: Rc<TrackedTask<T>>, remove: F) -> Self {
        Self {
            tracked,
            remove: Some(remove),
            settled: false,
        }
    }

    fn remove(&mut self) {
        if let Some(remove) = self.remove.take() {
            remove(&self.tracked);
        }
    }

    fn finish(mut self, result: ExecutionOperationResult<T>) {
        self.tracked
            .done
            .send_replace(Some(result.map_err(Rc::new)));
        self.settled = true;
    }
}

impl<T: Clone, F: FnOnce(&Rc<TrackedTask<T>>)> Drop for TrackedTaskGuard<T, F> {
    fn drop(&mut self) {
        if !self.settled {
            // Waiters keep a sender alive even after the map entry is gone.
            self.tracked
                .done
                .send_replace(Some(Err(Rc::new(contained_panic_error().into()))));
        }
        self.remove();
    }
}

#[derive(Debug)]
pub(crate) struct SharedCoordinatorError(AdmissionAbortReason);

impl std::fmt::Display for SharedCoordinatorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for SharedCoordinatorError {}

impl DiagnosticError for SharedCoordinatorError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        let error = self.0.as_ref().as_ref();
        match execution_error_input(error) {
            ErrorInput::Diagnostic(error) => error.diagnostic_metadata(),
            _ => error_metadata(error),
        }
    }
}

pub(crate) fn shared_error(error: AdmissionAbortReason) -> Box<dyn Error> {
    Rc::try_unwrap(error).unwrap_or_else(|shared| Box::new(SharedCoordinatorError(shared)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectOutcome {
    Released,
    Completed,
    Failed,
}

type RunningRead = dyn Fn(&str) -> bool;

struct ExecutionReadState {
    locks: Rc<KeyedLock>,
    ownership: Rc<ExecutionOwnership>,
    repository: Rc<dyn ChatExecutionControlRepository>,
    stop_tasks: RefCell<IndexMap<String, Rc<TrackedTask<ChatStopOutcome>>>>,
    is_chat_running: Rc<RunningRead>,
    new_id: Rc<dyn Fn() -> String>,
}

#[async_trait(?Send)]
impl ChatExecutionQueries for ExecutionReadState {
    async fn read_chat_execution_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        read_execution_control(&*self.repository, &self.locks, chat).await
    }

    fn owns_execution(&self, chat_id: &str) -> bool {
        self.ownership.has_owner(chat_id) || (self.is_chat_running)(chat_id)
    }

    fn is_chat_turn_reserved(&self, chat: &str) -> bool {
        self.ownership.is_turn_reserved(chat)
    }

    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        self.ownership.turn_reserved_chat_ids()
    }

    fn is_chat_stop_in_flight(&self, chat: &str) -> bool {
        self.stop_tasks.borrow().contains_key(chat)
    }
}

/// Exposes the real query facet before the dispatch ports exist. No command
/// facet, admission hooks, or queue drivers exist until `bind` consumes it.
pub struct ChatExecutionStartup(Rc<ExecutionReadState>);

impl ChatExecutionStartup {
    pub fn new(
        repository: Rc<dyn ChatExecutionControlRepository>,
        is_chat_running: impl Fn(&str) -> bool + 'static,
        new_id: impl Fn() -> String + 'static,
    ) -> Self {
        Self::with_settlement(repository, is_chat_running, new_id, None)
    }

    pub fn with_chat_owners(
        repository: Rc<dyn ChatExecutionControlRepository>,
        is_chat_running: impl Fn(&str) -> bool + 'static,
        new_id: impl Fn() -> String + 'static,
        chat_owners: Rc<crate::chat_owner::ChatSupervisor>,
    ) -> Self {
        Self::with_settlement(repository, is_chat_running, new_id, Some(chat_owners))
    }

    fn with_settlement(
        repository: Rc<dyn ChatExecutionControlRepository>,
        is_chat_running: impl Fn(&str) -> bool + 'static,
        new_id: impl Fn() -> String + 'static,
        settlement: Option<Rc<crate::chat_owner::ChatSupervisor>>,
    ) -> Self {
        let new_id: Rc<dyn Fn() -> String> = Rc::new(new_id);
        let ownership = Rc::new(ExecutionOwnership::with_settlement(
            {
                let new_id = new_id.clone();
                move || new_id()
            },
            settlement,
        ));
        Self(Rc::new(ExecutionReadState {
            locks: Rc::new(KeyedLock::new()),
            ownership,
            repository,
            stop_tasks: RefCell::default(),
            is_chat_running: Rc::new(is_chat_running),
            new_id,
        }))
    }

    pub fn queries(&self) -> Rc<dyn ChatExecutionQueries> {
        self.0.clone()
    }

    pub fn bind(
        self,
        deps: ChatExecutionDispatchDeps,
        clock: Rc<dyn Clock>,
        performance_now: impl Fn() -> f64 + 'static,
    ) -> Rc<ChatExecutionCoordinator> {
        ChatExecutionCoordinator::from_read_state(self.0, deps, clock, performance_now)
    }
}

pub struct ChatExecutionCoordinator {
    self_ref: Weak<Self>,
    query_state: Rc<ExecutionReadState>,
    locks: Rc<KeyedLock>,
    shutting_down: Cell<bool>,
    ownership: Rc<ExecutionOwnership>,
    dispatch_tasks: RefCell<IndexMap<u64, Rc<TrackedTask<()>>>>,
    next_task: Cell<u64>,
    turn_runner: Rc<dyn AgentTurnRunnerPort>,
    get_drain_options: Rc<QueueDrainOptionsResolver>,
    options: ChatExecutionCoordinatorOptions,
    queue_drainer: QueueDrainer,
    controls: Rc<ChatExecutionControlOperations>,
    accepted_input: AcceptedInputHandler,
    input_transcript: AcceptedInputTranscript,
    steer_input: Rc<SteerInputDelivery>,
    queued_steers: Rc<QueuedSteerDelivery>,
    control_input: ControlInputDelivery,
    listeners: ListenerSet<Listener>,
    new_id: Rc<dyn Fn() -> String>,
    logger: ScopedLogger,
}

struct CoordinatorPorts(Weak<ChatExecutionCoordinator>);

impl CoordinatorPorts {
    fn owner(&self) -> ExecutionOperationResult<Rc<ChatExecutionCoordinator>> {
        self.0
            .upgrade()
            .ok_or_else(|| Box::new(server_shutting_down_error()) as Box<dyn Error>)
    }
}

impl ChatExecutionCoordinator {
    pub fn new(
        deps: ChatExecutionCoordinatorDeps,
        clock: Rc<dyn Clock>,
        new_id: impl Fn() -> String + 'static,
        performance_now: impl Fn() -> f64 + 'static,
    ) -> Rc<Self> {
        let ChatExecutionCoordinatorDeps {
            turn_runner,
            input_transcript,
            get_drain_options,
            controls,
            options,
        } = deps;
        let startup = ChatExecutionStartup::new(
            controls,
            {
                let turn_runner = turn_runner.clone();
                move |chat| turn_runner.is_chat_running(chat)
            },
            new_id,
        );
        startup.bind(
            ChatExecutionDispatchDeps {
                turn_runner,
                input_transcript,
                get_drain_options,
                options,
            },
            clock,
            performance_now,
        )
    }

    fn from_read_state(
        query_state: Rc<ExecutionReadState>,
        deps: ChatExecutionDispatchDeps,
        clock: Rc<dyn Clock>,
        performance_now: impl Fn() -> f64 + 'static,
    ) -> Rc<Self> {
        let new_id = query_state.new_id.clone();
        Rc::new_cyclic(|self_ref| {
            let ports = Rc::new(CoordinatorPorts(self_ref.clone()));
            let locks = query_state.locks.clone();
            let ownership = query_state.ownership.clone();
            let input_transcript =
                AcceptedInputTranscript::new(deps.input_transcript, clock.clone());
            let controls = Rc::new(ChatExecutionControlOperations::new(
                query_state.repository.clone(),
                locks.clone(),
                ports.clone(),
                deps.options.project_admission.clone(),
                deps.options.attachment_admission.clone(),
                clock,
                {
                    let new_id = new_id.clone();
                    move || new_id()
                },
            ));
            let steer_input = Rc::new(SteerInputDelivery::new(
                SteerInputDeliveryOptions {
                    turn_runner: deps.turn_runner.clone(),
                    ownership: ownership.clone(),
                    host: ports.clone(),
                },
                {
                    let new_id = new_id.clone();
                    move || new_id()
                },
            ));
            let queued_steers = Rc::new(QueuedSteerDelivery::new(
                QueuedSteerDeliveryOptions {
                    controls: controls.clone(),
                    steer_input: steer_input.clone(),
                    host: ports.clone(),
                },
                {
                    let new_id = new_id.clone();
                    move || new_id()
                },
            ));
            let control_input = ControlInputDelivery::new(ports.clone());
            let accepted_input = AcceptedInputHandler::new(
                AcceptedInputDeps {
                    controls: controls.clone(),
                    coordinator: ports.clone(),
                    project_admission: deps.options.project_admission.clone(),
                },
                performance_now,
                {
                    let new_id = new_id.clone();
                    move || new_id()
                },
            );
            let queue_drainer = QueueDrainer::new(
                QueueDispatchDeps {
                    ownership: ownership.clone(),
                    controls: controls.clone(),
                    turn_runner: deps.turn_runner.clone(),
                    get_drain_options: Box::new({
                        let resolve = deps.get_drain_options.clone();
                        move |chat| resolve(chat)
                    }),
                    selection_admission: deps.options.selection_admission_lock.clone(),
                    project_admission: deps.options.project_admission.clone(),
                    attachment_admission: deps.options.attachment_admission.clone(),
                    callbacks: ports,
                },
                {
                    let new_id = new_id.clone();
                    move || new_id()
                },
            );
            Self {
                self_ref: self_ref.clone(),
                query_state,
                locks,
                shutting_down: Cell::new(false),
                ownership,
                dispatch_tasks: RefCell::default(),
                next_task: Cell::new(0),
                turn_runner: deps.turn_runner,
                get_drain_options: deps.get_drain_options,
                options: deps.options,
                queue_drainer,
                controls,
                accepted_input,
                input_transcript,
                steer_input,
                queued_steers,
                control_input,
                listeners: ListenerSet::default(),
                new_id,
                logger: create_logger("queue"),
            }
        })
    }

    fn owned(&self) -> Rc<Self> {
        // INFALLIBLE: only the Rc constructor creates a coordinator.
        self.self_ref.upgrade().expect("coordinator is owned by Rc")
    }

    fn listen(
        &self,
        listener: impl for<'a> Fn(CoordinatorEvent<'a>) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listeners.subscribe(Rc::new(listener))
    }

    fn emit(&self, event: CoordinatorEvent<'_>) -> ExecutionOperationResult<()> {
        let listeners = self.listeners.snapshot();
        for listener in listeners {
            listener(event)?;
        }
        Ok(())
    }

    pub fn on_execution_control_updated(
        &self,
        callback: impl Fn(&str, &StoredChatExecutionControlState) -> ExecutionOperationResult<()>
        + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::ExecutionControlUpdated(chat, control) = event {
                callback(chat, control)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_session_stopped(
        &self,
        callback: impl Fn(
            &str,
            ChatStopOutcome,
            ChatStopIntent,
            Option<&TurnIdentity>,
        ) -> ExecutionOperationResult<()>
        + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::SessionStopped(chat, outcome, intent, turn) = event {
                callback(chat, outcome, intent, turn)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_stop_at_marker(
        &self,
        callback: impl Fn(
            &str,
            ChatStopIntent,
            Option<&TurnIdentity>,
            StopPublication,
        ) -> ExecutionOperationResult<()>
        + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::StopAtMarker(chat, intent, turn, pending) = event {
                callback(chat, intent, turn, pending.clone())
            } else {
                Ok(())
            }
        })
    }

    pub fn on_chat_idle(
        &self,
        callback: impl Fn(&str) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::ChatIdle(chat) = event {
                callback(chat)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_project_unavailable(
        &self,
        callback: impl Fn(&str, &DomainError) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::ProjectUnavailable(chat, error) = event {
                callback(chat, error)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_turn_failed(
        &self,
        callback: impl Fn(&str, &str, &RunAgentTurnOptions) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::TurnFailed(chat, message, options) = event {
                callback(chat, message, options)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_turn_settled(
        &self,
        callback: impl Fn(&str, &TurnIdentity) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::TurnSettled(chat, turn) = event {
                callback(chat, turn)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_processing_invalidated(
        &self,
        callback: impl Fn(&str, ProcessingInvalidation) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::ProcessingInvalidated(chat, cause) = event {
                callback(chat, cause)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_input_accepted(
        &self,
        callback: impl Fn(&str, Option<&str>) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::InputAccepted(chat, run) = event {
                callback(chat, run)
            } else {
                Ok(())
            }
        })
    }

    pub fn on_turn_started(
        &self,
        callback: impl Fn(&str, &str) -> ExecutionOperationResult<()> + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::TurnStarted(chat, run) = event {
                callback(chat, run)
            } else {
                Ok(())
            }
        })
    }

    pub fn subscribe_run_ended_committed(
        &self,
        source: &dyn RunEndedCommittedSource,
    ) -> Subscription {
        let owner = self.self_ref.clone();
        source.subscribe_run_ended_committed(Rc::new(move |chat, run| {
            if let Some(owner) = owner.upgrade() {
                owner.mark_run_terminal_committed(chat, run);
            }
        }))
    }

    // Dropping an HTTP waiter must not cancel an admission, dispatch, or Stop.
    async fn owned_operation<T: 'static>(
        &self,
        operation: LocalExecutionFuture<'static, T>,
    ) -> ExecutionOperationResult<T> {
        let mut operation = Box::pin(contain_future("execution.owned_operation", operation));
        // Promise work starts before it is handed off. Register FIFO lock
        // waiters and run synchronous admission before the next task runs.
        if let Poll::Ready(result) = poll_once(operation.as_mut()) {
            return self.execution_result(result);
        }
        let owner = self.owned();
        let errors = self.options.unhandled_rejections.clone();
        let (done, result) = oneshot::channel();
        tokio::task::spawn_local(async move {
            let result = operation.await;
            let panicked = result.is_err();
            if let Err(Err(error)) = done.send(owner.execution_result(result))
                && !panicked
            {
                errors.report(execution_error_input(error.as_ref()));
            }
        });
        result.await?
    }

    fn execution_result<T>(
        &self,
        result: Result<ExecutionOperationResult<T>, PanicReport>,
    ) -> ExecutionOperationResult<T> {
        contained_result(&self.logger, "chat execution failed", result)
    }

    fn report_tracked_error<T: Clone>(
        &self,
        tracked: &TrackedTask<T>,
        result: &ExecutionOperationResult<T>,
    ) {
        if let Err(error) = result
            && tracked.waiters.get() == 0
        {
            self.options
                .unhandled_rejections
                .report(execution_error_input(error.as_ref()));
        }
    }

    fn track_dispatch(&self, task: LocalExecutionFuture<'static>) {
        let owner = self.owned();
        let id = self.next_task.get();
        self.next_task.set(id.wrapping_add(1));
        let tracked = Rc::new(TrackedTask::new());
        self.dispatch_tasks.borrow_mut().insert(id, tracked.clone());
        let guard = TrackedTaskGuard::new(tracked.clone(), {
            let owner = owner.clone();
            move |tracked| {
                let mut tasks = owner.dispatch_tasks.borrow_mut();
                if tasks
                    .get(&id)
                    .is_some_and(|current| Rc::ptr_eq(current, tracked))
                {
                    tasks.shift_remove(&id);
                }
            }
        });
        let mut task = Box::pin(contain_future("execution.dispatch", task));
        let first = poll_once(task.as_mut());
        tokio::task::spawn_local(async move {
            let result = match first {
                Poll::Ready(result) => result,
                Poll::Pending => task.await,
            };
            let result = result.and_then(|result| {
                contain_sync("execution.dispatch.report", || {
                    owner.report_tracked_error(&tracked, &result);
                    result
                })
            });
            test_fault::maybe_panic("execution.dispatch.settle");
            guard.finish(owner.execution_result(result));
        });
    }

    pub fn begin_shutdown(&self) -> Vec<String> {
        self.shutting_down.set(true);
        self.ownership.shutdown_candidates()
    }

    pub async fn abort_for_shutdown(&self, chat_id: &str) -> ExecutionOperationResult<bool> {
        Ok(is_stop_satisfied(
            self.request_stop(chat_id, ChatStopIntent::Stop)
                .wait()
                .await?,
        ))
    }

    pub async fn wait_for_execution_owners(&self) {
        self.ownership.wait_for_owners().await;
    }

    pub fn retire_for_shutdown(&self) {
        self.ownership.revoke_for_shutdown(&shutdown_reason());
    }

    pub async fn wait_for_dispatches(&self) -> ExecutionOperationResult<()> {
        loop {
            let tasks: Vec<_> = self.dispatch_tasks.borrow().values().cloned().collect();
            if tasks.is_empty() {
                return Ok(());
            }
            futures::future::try_join_all(tasks.iter().map(|task| task.wait())).await?;
        }
    }

    pub async fn on_agent_turn_terminal(
        &self,
        chat_id: &str,
        turn: Option<&TurnEventMetadata>,
        outcome: AgentTurnSettlementOutcome,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        self.settle_terminal(chat_id, turn, outcome, None, None)
            .await
    }

    pub async fn settle_projected_terminal(
        &self,
        projection: &TerminalProjection,
        outcome: AgentTurnSettlementOutcome,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        self.settle_projected_terminal_with_return(projection, outcome, None)
            .await
    }

    pub async fn settle_projected_terminal_with_return(
        &self,
        projection: &TerminalProjection,
        outcome: AgentTurnSettlementOutcome,
        continuation: Option<crate::chat_owner::TerminalReturn>,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        self.settle_terminal(
            projection.chat_id(),
            projection.turn(),
            outcome,
            Some(projection),
            continuation,
        )
        .await
    }

    pub fn capture_terminal_return(
        &self,
        projection: &TerminalProjection,
    ) -> Option<crate::chat_owner::TerminalReturn> {
        self.ownership
            .capture_terminal_return(projection.chat_id(), projection.turn()?.turn_id.as_deref()?)
    }

    async fn settle_terminal(
        &self,
        chat_id: &str,
        turn: Option<&TurnEventMetadata>,
        outcome: AgentTurnSettlementOutcome,
        projection: Option<&TerminalProjection>,
        continuation: Option<crate::chat_owner::TerminalReturn>,
    ) -> ExecutionOperationResult<WorkingDirectorySettlement> {
        if !self.options.host.chat_exists(chat_id) {
            let identity = turn.map(TurnEventMetadata::identity);
            if let Some(attempt) = self.ownership.attempt(chat_id)
                && attempt.matches(identity.as_ref())
            {
                self.retire_attempt(chat_id, &attempt, None)?;
            }
            return Ok(WorkingDirectorySettlement::Settled);
        }
        settle_agent_turn_with_return(
            TerminalSettlementDependencies {
                ownership: &self.ownership,
                control: self.controls.as_ref(),
                working_directory: self.options.working_directory_settlement.as_deref(),
                host: &TerminalSettlement {
                    coordinator: self,
                    projection,
                },
            },
            chat_id,
            turn,
            outcome,
            continuation,
        )
        .await
    }

    pub fn mark_run_terminal_committed(&self, chat_id: &str, run_id: &str) {
        self.ownership.mark_run_terminal_committed(chat_id, run_id);
    }

    pub fn replace_turn_with_transcript_snapshot_reservation(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> Option<TranscriptSnapshotReservation> {
        let mut reservation = self
            .ownership
            .replace_turn_with_transcript_snapshot(chat_id, turn)?;
        let untracked = reservation.clone();
        self.ownership
            .track_repair_snapshot(&mut reservation, || self.snapshot_release_guard(untracked));
        Some(reservation)
    }

    pub fn get_queued_turn_finalization(
        &self,
        chat_id: &str,
        turn_id: Option<&str>,
    ) -> Option<QueuedTurnFinalization> {
        self.ownership.finalization(chat_id, turn_id)
    }

    pub async fn check_chat_idle(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if self.shutting_down.get()
            || self.ownership.is_draining(chat_id)
            || self.turn_runner.is_chat_running(chat_id)
        {
            return Ok(());
        }
        let control = self.read_chat_execution_control(chat_id).await?;
        if self.is_drain_suppressed(chat_id) {
            // The Stop waiter rearms this drain when it lifts suppression.
            if self.ownership.has_drain_request(chat_id)
                && self
                    .ownership
                    .has_suppression(chat_id, DrainSuppressionReason::ManualStop)
            {
                return Ok(());
            }
            if !has_pending_turn_input(&control) {
                self.ownership.consume_drain_request(chat_id);
                self.emit(CoordinatorEvent::ChatIdle(chat_id))?;
            }
            return Ok(());
        }
        let blocked = control.pause.is_some() || !self.options.host.can_dispatch(chat_id);
        if !blocked
            && (!control.control_entries.is_empty()
                || control
                    .entries
                    .iter()
                    .any(|entry| entry.status == StoredQueueEntryStatus::Queued))
        {
            return self.trigger_drain(chat_id).await;
        }
        if blocked || !has_pending_turn_input(&control) {
            self.ownership.consume_drain_request(chat_id);
            self.emit(CoordinatorEvent::ChatIdle(chat_id))?;
        }
        Ok(())
    }

    pub fn retry_queued_steers(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.queued_steers.retry(chat_id)
    }

    pub async fn read_chat_execution_control(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.controls.read(chat_id).await
    }

    pub async fn create_chat_queue_entry(
        &self,
        chat_id: &str,
        content: String,
        command: Option<QueueCommandIdentity>,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        self.controls
            .create(
                chat_id,
                &QueueEntryInput {
                    raw_content: None,
                    content,
                    images: Vec::new(),
                    command,
                    submission: None,
                },
                None,
            )
            .await
    }

    pub async fn replace_chat_queue_entry(
        &self,
        chat_id: &str,
        input: &ReplaceQueueEntryInput,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        self.controls.replace(chat_id, input).await
    }

    pub async fn delete_chat_queue_entry(
        &self,
        chat_id: &str,
        input: &DeleteQueueEntryInput,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        self.controls.delete(chat_id, input).await
    }

    pub async fn move_chat_queue_entry(
        &self,
        chat_id: &str,
        input: &MoveQueueEntryInput,
    ) -> ExecutionOperationResult<QueueMoveResult> {
        self.controls.move_entry(chat_id, input).await
    }

    pub async fn deliver_control_input(
        &self,
        chat_id: &str,
        content: &str,
        transcript_view_id: &str,
        emitting_run_id: Option<&str>,
        signal: ControlInputSignal<'_>,
        on_control_run: ControlRunReserved<'_>,
    ) -> ExecutionOperationResult<()> {
        self.control_input
            .deliver(
                chat_id,
                content,
                transcript_view_id,
                emitting_run_id,
                signal,
                on_control_run,
            )
            .await
    }

    pub async fn deliver_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        match self
            .offer_server_control_input(chat_id, &input, signal, None)
            .await?
        {
            ServerControlOffer::Delivered => Ok(ServerControlDisposition::Delivered),
            ServerControlOffer::Queued => Ok(ServerControlDisposition::Queued),
            ServerControlOffer::AfterTurn { attempt } => {
                tokio::select! {
                    biased;
                    () = signal.token.cancelled() => return Err((signal.reason)()),
                    () = attempt.wait_until_settled() => {}
                }
                self.queue_server_control_input(chat_id, &input, signal)
                    .await
            }
        }
    }

    pub async fn offer_server_control_input(
        &self,
        chat_id: &str,
        input: &ServerControlInput,
        signal: ControlInputSignal<'_>,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<ServerControlOffer> {
        self.check_server_control(chat_id, signal)?;
        let control = self.controls.read(chat_id).await?;
        signal.check()?;
        if control.pause.is_none()
            && control.control_entries.is_empty()
            && let Some(target) = self
                .steer_input
                .capture_control_target(chat_id, deadline)
                .await
        {
            return Ok(
                match self
                    .control_input
                    .offer_to_captured_target(
                        chat_id,
                        &input.content,
                        &input.transcript_view_id,
                        &target,
                        signal,
                    )
                    .await?
                {
                    CapturedControlOffer::Delivered => ServerControlOffer::Delivered,
                    CapturedControlOffer::AfterTurn { attempt } => {
                        ServerControlOffer::AfterTurn { attempt }
                    }
                },
            );
        }
        self.queue_server_control_input(chat_id, input, signal)
            .await?;
        Ok(ServerControlOffer::Queued)
    }

    fn check_server_control(
        &self,
        chat_id: &str,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<()> {
        signal.check()?;
        if self.shutting_down.get() {
            return Err(Box::new(server_shutting_down_error()));
        }
        if !self.options.host.chat_exists(chat_id) {
            return Err(Box::new(chat_not_found_error()));
        }
        Ok(())
    }

    pub async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: &ServerControlInput,
        signal: ControlInputSignal<'_>,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        self.check_server_control(chat_id, signal)?;
        let owner = self.owned();
        let (chat_id, input) = (chat_id.to_owned(), input.clone());
        self.owned_operation(Box::pin(async move {
            owner.controls.enqueue_control(&chat_id, &input).await?;
            owner.request_drain(&chat_id, "server control input")?;
            Ok(ServerControlDisposition::Queued)
        }))
        .await
    }

    pub async fn admit_user_input(
        &self,
        chat_id: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        let inserted = self
            .input_transcript
            .register(chat_id, content, options)
            .await?;
        if inserted {
            // The original's promise-based admission lets the commit observers
            // see the input before dispatch begins. A wait in the failure path
            // would also hold the reservation while observing a run terminal.
            self.options
                .host
                .wait_for_transcript_commit_dispatch(chat_id)
                .await;
            self.emit(CoordinatorEvent::InputAccepted(
                chat_id,
                options.turn_id.as_deref(),
            ))?;
        }
        Ok(inserted)
    }

    pub fn reserve_direct_turn(
        &self,
        chat_id: &str,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<DirectTurnReservation> {
        self.assert_unowned(chat_id)?;
        let reservation = self.ownership.reserve_direct(chat_id, turn)?;
        // The caller never receives a reservation whose notification panicked.
        let abandon = defer({
            let reservation = reservation.clone();
            move || self.abandon_direct(&reservation)
        });
        let notified = contain_sync("execution.direct.reserve", || {
            test_fault::maybe_panic("execution.direct.reserve");
            if let Some(id) = turn.turn_id.as_deref().filter(|id| !id.is_empty()) {
                self.emit(CoordinatorEvent::TurnStarted(chat_id, id))?;
            }
            self.emit(CoordinatorEvent::ProcessingInvalidated(
                chat_id,
                ProcessingInvalidation::DirectTurnReserved,
            ))
        });
        test_fault::maybe_panic("execution.direct.reserve.settle");
        // An ordinary notification error also leaves the caller without a reservation.
        if matches!(notified, Ok(Ok(()))) {
            abandon.disarm();
        }
        self.execution_result(notified)?;
        Ok(reservation)
    }

    pub fn assert_direct_turn_reservation_active(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        if !self.ownership.is_direct_current(reservation) {
            return Err(Box::new(DomainError::new(
                ErrorCode::SESSION_BUSY,
                "Direct turn reservation is no longer active",
                409,
                true,
            )));
        }
        Ok(())
    }

    fn assert_unowned(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if self.shutting_down.get() {
            return Err(Box::new(server_shutting_down_error()));
        }
        if self.owns_execution(chat_id) {
            return Err(Box::new(DomainError::new(
                ErrorCode::SESSION_BUSY,
                "Another chat turn already owns execution",
                409,
                true,
            )));
        }
        Ok(())
    }

    pub fn owns_execution(&self, chat_id: &str) -> bool {
        self.query_state.owns_execution(chat_id)
    }

    pub async fn run_reserved_turn(
        &self,
        reservation: DirectTurnReservation,
        content: String,
        options: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner
                .run_direct(&reservation, &content, options, None, None)
                .await
        }))
        .await
    }

    pub async fn release_direct_turn(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.finish_direct_owned(reservation, DirectOutcome::Released)
            .await
    }

    pub async fn complete_direct_turn(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.finish_direct_owned(reservation, DirectOutcome::Completed)
            .await
    }

    pub async fn fail_direct_turn(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.finish_direct_owned(reservation, DirectOutcome::Failed)
            .await
    }

    async fn finish_direct_owned(
        &self,
        reservation: &DirectTurnReservation,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        let reservation = reservation.clone();
        self.owned_operation(Box::pin(async move {
            owner.finish_direct(&reservation, outcome).await
        }))
        .await
    }

    pub async fn requeue_and_pause_chat(
        &self,
        chat_id: &str,
        entry_id: &str,
        kind: AutomaticQueuePauseKind,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.controls
            .requeue_and_pause(chat_id, entry_id, kind)
            .await
    }

    fn invalidate_processing(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.emit(CoordinatorEvent::ProcessingInvalidated(
            chat_id,
            ProcessingInvalidation::StateChanged,
        ))
    }

    fn is_drain_suppressed(&self, chat_id: &str) -> bool {
        self.ownership
            .has_suppression(chat_id, DrainSuppressionReason::Abort)
            || self
                .ownership
                .has_suppression(chat_id, DrainSuppressionReason::Deletion)
    }

    fn request_drain(&self, chat_id: &str, context: &str) -> ExecutionOperationResult<()> {
        self.ownership.request_drain(chat_id);
        if let Some(task) = self.prepare_drain(chat_id)? {
            let context = context.to_owned();
            let logger = self.logger.clone();
            spawn_contained(
                "execution.drain.task",
                Rc::new(self.logger.clone()),
                async move {
                    if let Err(error) = task.await {
                        logger.error(&format!("queue: {context} drain error: {error}"));
                    }
                },
            );
        }
        Ok(())
    }

    pub async fn trigger_drain(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if let Some(task) = self.prepare_drain(chat_id)? {
            self.owned_operation(task).await?;
        }
        Ok(())
    }

    fn prepare_drain(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<Option<LocalExecutionFuture<'static>>> {
        if self.shutting_down.get() {
            return Ok(None);
        }
        if self.ownership.has_direct(chat_id)
            || self.ownership.has_transcript_snapshot(chat_id)
            || self.ownership.is_draining(chat_id)
            || self.ownership.has_attempt(chat_id)
        {
            self.ownership.request_drain(chat_id);
            return Ok(None);
        }
        if self.is_drain_suppressed(chat_id) || self.turn_runner.is_chat_running(chat_id) {
            return Ok(None);
        }
        self.ownership.consume_drain_request(chat_id);
        self.ownership.begin_drain(chat_id)?;
        self.ownership.consume_drain_request(chat_id);
        let owner = self.owned();
        let chat_id = chat_id.to_owned();
        let completed = Rc::new(Cell::new(false));
        let exited = Rc::new(Cell::new(false));
        // Armed before the task exists: a task dropped before its first poll still ends the drain.
        let exit = defer({
            let owner = owner.clone();
            let chat_id = chat_id.clone();
            let completed = completed.clone();
            let exited = exited.clone();
            move || {
                if !completed.get() {
                    owner.retire_abandoned_attempt(&chat_id);
                }
                owner.ownership.end_drain(&chat_id);
                owner.ownership.exit_manual_stop(&chat_id, false);
                owner.ownership.notify_owners_changed();
                // The task's own exit invalidates processing once; a dropped task cannot.
                if !exited.get() {
                    owner.refresh_processing_after_panic(&chat_id);
                }
            }
        });
        Ok(Some(Box::pin(async move {
            let result = contain_future("execution.drain", owner.queue_drainer.run(&chat_id)).await;
            test_fault::maybe_panic("execution.drain.settle");
            completed.set(result.is_ok());
            exited.set(true);
            exit.run_now();
            owner.invalidate_processing(&chat_id)?;
            owner.execution_result(result)?;
            if !owner.shutting_down.get() && owner.ownership.has_drain_request(&chat_id) {
                owner.check_chat_idle(&chat_id).await?;
            }
            Ok(())
        })))
    }

    fn retire_attempt(
        &self,
        chat_id: &str,
        attempt: &Rc<QueueExecutionAttempt>,
        reason: Option<&AdmissionAbortReason>,
    ) -> ExecutionOperationResult<()> {
        if self.ownership.retire_attempt(chat_id, attempt, reason) {
            self.emit(CoordinatorEvent::TurnSettled(chat_id, &attempt.identity()))?;
            self.ownership.notify_owners_changed();
        }
        Ok(())
    }

    async fn finish_direct(
        &self,
        reservation: &DirectTurnReservation,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        let abandon = defer(|| self.abandon_direct(reservation));
        let finished = contain_future(
            "execution.direct.finish",
            self.finish_direct_unguarded(reservation, outcome),
        )
        .await;
        if matches!(finished, Ok(Ok(()))) {
            abandon.disarm();
        }
        self.execution_result(finished)
    }

    async fn finish_direct_unguarded(
        &self,
        reservation: &DirectTurnReservation,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        if !self.ownership.is_direct_current(reservation) {
            return Ok(());
        }
        let chat = &reservation.chat_id;
        let attempt = self.ownership.attempt(chat);
        let pause = async {
            test_fault::maybe_panic("execution.direct.finish");
            if outcome == DirectOutcome::Failed
                && !attempt.as_ref().is_some_and(|a| a.has_terminal_commit())
                && self.options.host.chat_exists(chat)
                && self.options.host.execution_policy(chat)? == AgentExecutionPolicy::Literal
                && let Some(turn_id) = attempt.as_ref().and_then(|a| a.identity().turn_id)
            {
                self.controls
                    .pause_after_failure(chat, &FailurePauseCause::TurnFailed { turn_id })
                    .await?;
            }
            Ok(())
        }
        .await;
        if !self.ownership.is_direct_current(reservation) {
            return pause;
        }
        self.release_direct_owner(reservation, attempt, outcome)?;
        pause?;
        if !self.options.host.chat_exists(chat) || self.shutting_down.get() {
            return Ok(());
        }
        if outcome != DirectOutcome::Released || self.ownership.has_drain_request(chat) {
            let result = if outcome == DirectOutcome::Failed {
                self.check_chat_idle(chat).await
            } else {
                self.trigger_drain(chat).await
            };
            if let Err(error) = result {
                self.logger
                    .error(&format!("queue: direct completion drain error: {error}"));
            }
        }
        Ok(())
    }

    async fn run_direct(
        &self,
        reservation: &DirectTurnReservation,
        content: &str,
        options: RunAgentTurnOptions,
        dispatch: Option<DirectDispatch>,
        before_failure_release: Option<BeforeFailureRelease>,
    ) -> ExecutionOperationResult<()> {
        let client_message_id = options.client_message_id.clone();
        let returned = Cell::new(false);
        // An ordinary error that returns before settlement also releases the reservation; the
        // run's own path already discarded its input once it settled.
        let abandon = defer(|| {
            if !returned.get() || self.ownership.is_direct_current(reservation) {
                let chat = &reservation.chat_id;
                let discarded = contain_sync("execution.direct.discard", || {
                    self.input_transcript
                        .discard(chat, client_message_id.as_deref())
                });
                self.settle_detached("queue: direct input cleanup failed", discarded);
            }
            self.abandon_direct(reservation);
        });
        let ran = contain_future(
            "execution.direct.run",
            self.run_direct_unguarded(
                reservation,
                content,
                options,
                dispatch,
                before_failure_release,
            ),
        )
        .await;
        test_fault::maybe_panic("execution.direct.run.settle");
        returned.set(ran.is_ok());
        if matches!(ran, Ok(Ok(()))) {
            abandon.disarm();
        }
        self.execution_result(ran)
    }

    async fn run_direct_unguarded(
        &self,
        reservation: &DirectTurnReservation,
        content: &str,
        options: RunAgentTurnOptions,
        dispatch: Option<DirectDispatch>,
        before_failure_release: Option<BeforeFailureRelease>,
    ) -> ExecutionOperationResult<()> {
        self.assert_direct_turn_reservation_active(reservation)?;
        let chat = &reservation.chat_id;
        let identity = execution_turn_identity(&options.identity());
        let attempt = self
            .ownership
            .attempt(chat)
            .ok_or_else(|| std::io::Error::other("Direct turn execution attempt is missing"))?;
        if let Some(identity) = identity
            && !attempt.matches(Some(&identity))
        {
            attempt.replace_reserved_turn(identity)?;
        }
        attempt.mark_launching();
        // A dispatch panic settles like a dispatch failure so the turn publishes its outcome.
        let dispatched = contain_future("execution.direct.dispatch", async {
            check_admission(reservation)?;
            if let Some(dispatch) = dispatch {
                dispatch(reservation.execution_admission.clone()).await
            } else {
                let dispatched_options = RunAgentTurnOptions {
                    execution_admission: Some(reservation.execution_admission.clone()),
                    ..options.clone()
                };
                self.turn_runner
                    .run_agent_turn(chat, content, dispatched_options)
                    .await
            }
        })
        .await;
        let (outcome, result) = match self.execution_result(dispatched) {
            Ok(()) => (DirectOutcome::Completed, Ok(())),
            Err(error) => {
                let mut failure = error;
                if let Some(cleanup) = before_failure_release {
                    let shared = Rc::new(failure);
                    failure = match cleanup(shared.clone()).await {
                        Ok(()) => shared_error(shared),
                        Err(error) => aggregate_failure(
                            shared,
                            error,
                            format!("Direct input cleanup failed for {chat}"),
                        ),
                    };
                }
                // A committed terminal owns the outcome before settlement. Unlike
                // Bun's direct catch, this fallback applies its ledger and queue fence.
                let publish = if reservation.execution_admission.signal().is_cancelled()
                    || attempt.has_terminal_commit()
                {
                    Ok(())
                } else {
                    self.emit(CoordinatorEvent::TurnFailed(
                        chat,
                        &failure.to_string(),
                        &options,
                    ))
                };
                (DirectOutcome::Failed, publish.and(Err(failure)))
            }
        };
        self.input_transcript
            .discard(chat, options.client_message_id.as_deref())?;
        self.finish_direct(reservation, outcome).await?;
        result
    }

    async fn schedule_control_run(
        &self,
        chat: &str,
        content: &str,
        view: &str,
        on_reserved: ControlRunReserved<'_>,
    ) -> ExecutionOperationResult<()> {
        let client_request_id = (self.new_id)();
        let turn_id = (self.new_id)();
        let reservation = self.reserve_direct_turn(
            chat,
            &TurnIdentity {
                client_request_id: Some(client_request_id.clone()),
                turn_id: Some(turn_id.clone()),
            },
        )?;
        // The callback borrows the caller's state. The guard releases a reservation
        // if that caller stops waiting before the hidden run can be scheduled.
        let mut guard = PendingControlReservation {
            owner: self.owned(),
            reservation: Some(reservation.clone()),
        };
        let options = async {
            self.assert_direct_turn_reservation_active(&reservation)?;
            if self.is_drain_suppressed(chat) || !self.options.host.chat_exists(chat) {
                return Err(Box::new(control_input_blocked_error()) as Box<dyn Error>);
            }
            check_admission(&reservation)?;
            let control = self.controls.read(chat).await?;
            self.assert_direct_turn_reservation_active(&reservation)?;
            check_admission(&reservation)?;
            if has_pending_turn_input(&control) || control.pause.is_some() {
                return Err(Box::new(control_input_blocked_error()));
            }
            self.options
                .project_admission
                .assert_available(chat, None)
                .await?;
            let selection = self
                .options
                .selection_admission_lock
                .run_exclusive_with_abort_reason(
                    &format!("chat:{chat}"),
                    || ready((self.get_drain_options)(chat)),
                    reservation.execution_admission.signal(),
                    || admission_error(&reservation),
                )
                .await??;
            self.assert_direct_turn_reservation_active(&reservation)?;
            check_admission(&reservation)?;
            let options = RunAgentTurnOptions {
                client_request_id: Some(client_request_id),
                client_message_id: Some((self.new_id)()),
                transcript_view_id: Some(view.into()),
                turn_id: Some(turn_id.clone()),
                command_type: Some(TurnCommandType::AgentRun),
                ..selection
            };
            on_reserved(&turn_id)?;
            Ok(options)
        }
        .await;
        guard.reservation = None;
        let options = match options {
            Ok(options) => options,
            Err(failure) => {
                return match self.release_direct_turn(&reservation).await {
                    Ok(()) => Err(failure),
                    Err(error) => Err(aggregate_failure(
                        Rc::new(failure),
                        error,
                        format!("Failed to release control turn for {chat}"),
                    )),
                };
            }
        };
        let owner = self.owned();
        let content = content.to_owned();
        self.track_dispatch(Box::pin(async move {
            if let Err(error) = owner
                .run_direct(&reservation, &content, options, None, None)
                .await
            {
                owner
                    .logger
                    .error(&format!("queue: Server control turn failed: {error}"));
            }
            Ok(())
        }));
        Ok(())
    }

    fn request_stop(
        &self,
        chat_id: &str,
        intent: ChatStopIntent,
    ) -> Rc<TrackedTask<ChatStopOutcome>> {
        if let Some(task) = self.query_state.stop_tasks.borrow().get(chat_id) {
            return task.clone();
        }
        let interrupted = self.ownership.attempt(chat_id).map(|a| a.identity());
        let task = Rc::new(TrackedTask::new());
        self.query_state
            .stop_tasks
            .borrow_mut()
            .insert(chat_id.into(), task.clone());
        let owner = self.owned();
        let chat = chat_id.to_owned();
        let running = task.clone();
        let (project, projection) = oneshot::channel();
        let projection = async move { projection.await.unwrap_or(ChatStopOutcome::Failed) }
            .boxed_local()
            .shared();
        let positioned = Rc::new(Cell::new(false));
        let mut guard = TrackedTaskGuard::new(running.clone(), {
            let owner = owner.clone();
            let chat = chat.clone();
            move |tracked| {
                let mut tasks = owner.query_state.stop_tasks.borrow_mut();
                if tasks
                    .get(&chat)
                    .is_some_and(|current| Rc::ptr_eq(current, tracked))
                {
                    tasks.shift_remove(&chat);
                }
            }
        });
        let mut interrupt = Box::pin(contain_future("execution.stop.interrupt", {
            let owner = owner.clone();
            let chat = chat.clone();
            let position = {
                let owner = owner.clone();
                let chat = chat.clone();
                let turn = interrupted.clone();
                let positioned = positioned.clone();
                Box::new(move || {
                    positioned.set(true);
                    if let Err(error) = owner.emit(CoordinatorEvent::StopAtMarker(
                        &chat,
                        intent,
                        turn.as_ref(),
                        &projection,
                    )) {
                        owner
                            .options
                            .unhandled_rejections
                            .report(execution_error_input(error.as_ref()));
                    }
                })
            };
            async move {
                let reason = if owner.shutting_down.get() {
                    shutdown_reason()
                } else {
                    interruption_reason()
                };
                interrupt_agent_turn_at_marker(
                    &owner.ownership,
                    owner.as_ref(),
                    &chat,
                    position,
                    reason,
                )
                .await
            }
        }));
        let first = poll_once(interrupt.as_mut());
        tokio::task::spawn_local(async move {
            let stopped = match first {
                Poll::Ready(outcome) => outcome,
                Poll::Pending => interrupt.await,
            };
            let finished = contain_future("execution.stop.finish", async {
                test_fault::maybe_panic("execution.stop.finish");
                let outcome = match stopped {
                    Ok(Ok(outcome)) => outcome,
                    Ok(Err(error)) => {
                        owner.logger.warn(&format!(
                            "queue: provider interrupt failed ({chat}): {}",
                            match execution_error_input(error.as_ref()) {
                                ErrorInput::Diagnostic(error) => error.diagnostic_metadata().name,
                                _ => error_metadata(error.as_ref()).name,
                            }
                        ));
                        ChatStopOutcome::Failed
                    }
                    Err(report) => {
                        report.log_with(
                            &owner.logger,
                            "queue: provider interrupt failed",
                            &[("chatId", serde_json::Value::String(chat.clone()))],
                        );
                        ChatStopOutcome::Failed
                    }
                };
                let result = if positioned.get() {
                    let _ = project.send(outcome);
                    Ok(())
                } else {
                    owner.emit(CoordinatorEvent::SessionStopped(
                        &chat,
                        outcome,
                        intent,
                        interrupted.as_ref(),
                    ))
                };
                if outcome == ChatStopOutcome::InterruptRequested
                    && let Some(run) = interrupted
                        .as_ref()
                        .and_then(|turn| turn.turn_id.as_deref())
                {
                    owner
                        .options
                        .host
                        .wait_for_terminal_enqueue(&chat, run)
                        .await;
                }
                guard.remove();
                let result = owner
                    .invalidate_processing(&chat)
                    .and(result)
                    .map(|()| outcome);
                owner.report_tracked_error(&running, &result);
                result
            })
            .await;
            if finished.is_err() {
                guard.remove();
                owner.refresh_processing_after_panic(&chat);
            }
            test_fault::maybe_panic("execution.stop.settle");
            guard.finish(owner.execution_result(finished));
        });
        task
    }

    async fn stop(&self, chat_id: &str) -> ExecutionOperationResult<StopActiveTurnResult> {
        let drain_was_active = self.ownership.is_draining(chat_id);
        self.ownership.enter_abort_suppression(chat_id);
        self.ownership.enter_manual_stop(chat_id);
        let pause_completed = Cell::new(false);
        let release = || {
            self.ownership.clear_abort_suppression(chat_id);
            // A pause that never completed keeps no manual-stop hold, as a rejected pause does.
            let drain_still_active =
                pause_completed.get() && drain_was_active && self.ownership.is_draining(chat_id);
            self.ownership.exit_manual_stop(chat_id, drain_still_active);
        };
        let abandoned = defer(|| {
            release();
            self.rearm_after_panic(chat_id, "stop suppression release");
        });
        let paused = contain_future("execution.stop.pause", async {
            test_fault::maybe_panic("execution.stop.pause");
            self.controls.pause(chat_id).await
        })
        .await;
        // A panicking pause releases its suppression like a rejected pause.
        let outcome = match self.execution_result(paused) {
            Ok(_) => {
                pause_completed.set(true);
                self.request_stop(chat_id, ChatStopIntent::Stop)
                    .wait()
                    .await
            }
            Err(error) => Err(error),
        };
        test_fault::maybe_panic("execution.stop.release");
        abandoned.disarm();
        release();
        if self.ownership.has_drain_request(chat_id) {
            self.request_drain(chat_id, "stop suppression release")?;
        }
        Ok(StopActiveTurnResult {
            outcome: outcome?,
            control: self.read_chat_execution_control(chat_id).await?,
        })
    }

    fn rollback_deletion(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        self.ownership.clear_deletion_suppression(chat_id);
        self.request_drain(chat_id, "deletion rollback")
    }

    fn rollback_deletion_after_panic(&self, chat: &str) {
        let rolled_back = contain_sync("execution.deletion.suppression", || {
            self.rollback_deletion(chat)
        });
        self.settle_detached("queue: deletion suppression rollback failed", rolled_back);
    }

    fn refresh_processing_after_panic(&self, chat: &str) {
        let refresh = contain_sync("execution.processing.recover", || {
            self.invalidate_processing(chat)
        });
        self.settle_detached("queue: processing recovery failed", refresh);
    }

    /// Logs a detached cleanup's outcome without unwinding into the cleanup that follows.
    fn settle_detached(
        &self,
        context: &str,
        result: Result<ExecutionOperationResult<()>, PanicReport>,
    ) {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let _ = contain_sync("execution.cleanup.log", || {
                    self.logger.warn(&format!("{context}: {error}"));
                });
            }
            Err(report) => report.log(&self.logger, context),
        }
    }

    fn rearm_after_panic(&self, chat: &str, context: &str) {
        let rearmed = contain_sync("execution.drain.rearm", || {
            if self.ownership.has_drain_request(chat) {
                self.request_drain(chat, context)?;
            }
            Ok(())
        });
        self.settle_detached("queue: drain rearm failed", rearmed);
    }

    fn release_direct_owner(
        &self,
        reservation: &DirectTurnReservation,
        attempt: Option<Rc<QueueExecutionAttempt>>,
        outcome: DirectOutcome,
    ) -> ExecutionOperationResult<()> {
        let chat = &reservation.chat_id;
        self.ownership.release_direct(reservation);
        if let Some(attempt) = attempt
            && outcome != DirectOutcome::Completed
            && !(attempt.has_terminal_commit() && self.options.host.chat_exists(chat))
            && !self.turn_runner.is_chat_running(chat)
        {
            self.retire_attempt(chat, &attempt, None)?;
        }
        self.ownership.notify_owners_changed();
        self.invalidate_processing(chat)
    }

    /// Retires a panicked drain's attempt unless its provider or committed terminal still settles it.
    fn retire_abandoned_attempt(&self, chat: &str) {
        let retired = contain_sync("execution.drain.abandon", || {
            if let Some(attempt) = self.ownership.attempt(chat)
                && !attempt.is_settled()
                && !attempt.has_terminal_commit()
                && !self.turn_runner.is_chat_running(chat)
            {
                self.retire_attempt(chat, &attempt, None)?;
            }
            Ok(())
        });
        self.settle_detached("queue: abandoned drain cleanup failed", retired);
    }

    /// Releases a reservation whose holder panicked, unless Stop or a successor already replaced it.
    fn abandon_direct(&self, reservation: &DirectTurnReservation) {
        let released = contain_sync("execution.direct.abandon", || {
            if !self.ownership.is_direct_current(reservation) {
                return Ok(());
            }
            let attempt = self.ownership.attempt(&reservation.chat_id);
            self.release_direct_owner(reservation, attempt, DirectOutcome::Failed)
        });
        self.settle_detached("queue: direct turn cleanup failed", released);
    }

    fn resume_after_snapshot(&self, chat: &str) -> ExecutionOperationResult<()> {
        let requested = self.ownership.has_drain_request(chat);
        self.ownership.notify_owners_changed();
        if requested
            && self.options.host.chat_exists(chat)
            && !self.shutting_down.get()
            && let Some(task) = self.prepare_drain(chat)?
        {
            let chat = chat.to_owned();
            let owner = self.owned();
            spawn_contained(
                "execution.drain.task",
                Rc::new(self.logger.clone()),
                async move {
                    if let Err(error) = task.await {
                        owner.logger.warn(&format!("Deferred queue drain failed after exclusive operation release ({chat}): {error}"));
                    }
                },
            );
        }
        Ok(())
    }

    fn snapshot_release_guard(
        &self,
        reservation: TranscriptSnapshotReservation,
    ) -> Rc<SnapshotReleaseGuard> {
        let owner = Rc::downgrade(&self.owned());
        Rc::new(SnapshotReleaseGuard::new(Box::new(move || {
            if let Some(owner) = owner.upgrade() {
                owner.release_abandoned_snapshot(&reservation);
            }
        })))
    }

    /// Runs when the last holder drops a snapshot it never released, such as a panicked mutation.
    fn release_abandoned_snapshot(&self, reservation: &TranscriptSnapshotReservation) {
        let released = contain_sync("execution.snapshot.release", || {
            if self.ownership.release_matching_snapshot(reservation)? {
                self.resume_after_snapshot(&reservation.chat_id)?;
            }
            Ok(())
        });
        self.settle_detached(
            "queue: abandoned transcript snapshot release failed",
            released,
        );
    }
}

struct PendingControlReservation {
    owner: Rc<ChatExecutionCoordinator>,
    reservation: Option<DirectTurnReservation>,
}

impl Drop for PendingControlReservation {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            let owner = self.owner.clone();
            // Armed before the spawn: an unpolled task still releases the reservation.
            let abandon = defer({
                let owner = owner.clone();
                let reservation = reservation.clone();
                move || owner.abandon_direct(&reservation)
            });
            let logger = Rc::new(owner.logger.clone());
            spawn_contained("execution.direct.pending_release", logger, async move {
                let _abandon = abandon;
                if let Err(error) = owner
                    .finish_direct(&reservation, DirectOutcome::Released)
                    .await
                {
                    owner
                        .options
                        .unhandled_rejections
                        .report(execution_error_input(error.as_ref()));
                }
            });
        }
    }
}

fn shutdown_reason() -> AdmissionAbortReason {
    Rc::new(Box::new(std::io::Error::other(
        "Turn interrupted because the server is shutting down",
    )))
}

fn poll_once<F: Future + ?Sized>(task: Pin<&mut F>) -> Poll<F::Output> {
    task.poll(&mut Context::from_waker(Waker::noop()))
}

fn admission_error(reservation: &DirectTurnReservation) -> Box<dyn Error> {
    reservation.execution_admission.abort_reason().map_or_else(
        || Box::new(garcon_base::keyed_lock::LockAborted) as Box<dyn Error>,
        shared_error,
    )
}

fn check_admission(reservation: &DirectTurnReservation) -> ExecutionOperationResult<()> {
    if reservation.execution_admission.signal().is_cancelled() {
        return Err(admission_error(reservation));
    }
    Ok(())
}

struct TerminalSettlement<'a> {
    coordinator: &'a ChatExecutionCoordinator,
    projection: Option<&'a TerminalProjection>,
}

#[async_trait(?Send)]
impl TerminalSettlementHost for TerminalSettlement<'_> {
    fn execution_policy(&self, chat: &str) -> ExecutionOperationResult<AgentExecutionPolicy> {
        self.coordinator.options.host.execution_policy(chat)
    }

    fn retire(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutionOperationResult<()> {
        self.coordinator.retire_attempt(chat, attempt, None)?;
        if self
            .projection
            .is_some_and(|projection| projection.owns_retirement(chat, attempt))
        {
            return Ok(());
        }
        self.coordinator
            .emit(CoordinatorEvent::ProcessingInvalidated(
                chat,
                ProcessingInvalidation::TerminalReleased,
            ))
    }

    async fn check_idle(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.coordinator.check_chat_idle(chat).await
    }
}

#[async_trait(?Send)]
impl InterruptAgentTurnHost for ChatExecutionCoordinator {
    async fn abort_session(&self, chat: &str) -> ExecutionOperationResult<bool> {
        let acknowledged = self.turn_runner.abort_session(chat).await?;
        if self.shutting_down.get() {
            // Shutdown starts aborts inline, but Bun awaits before retiring the attempt.
            microtask_hop().await;
        }
        Ok(acknowledged)
    }

    async fn abort_at_marker(
        &self,
        chat: &str,
        marker: crate::chat_owner::StopPositioned,
    ) -> ExecutionOperationResult<bool> {
        if !self.options.host.chat_exists(chat) {
            // An unpublished start cannot have admitted producer frames.
            return Ok(marker.cancel_admission());
        }
        let acknowledged = self
            .turn_runner
            .abort_session_at_marker(chat, marker)
            .await?;
        if self.shutting_down.get() {
            microtask_hop().await;
        }
        Ok(acknowledged)
    }

    async fn position_idle_stop(
        &self,
        chat: &str,
        marker: crate::chat_owner::StopPositioned,
    ) -> ExecutionOperationResult<()> {
        self.turn_runner.position_idle_stop(chat, marker).await
    }

    fn retire(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
        reason: &AdmissionAbortReason,
    ) -> ExecutionOperationResult<()> {
        self.retire_attempt(chat, attempt, Some(reason))
    }
}

impl ChatExecutionControlOperationsHost for CoordinatorPorts {
    fn chat_exists(&self, chat: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|owner| owner.options.host.chat_exists(chat))
    }

    fn unsettled_queue_receipt_keys(&self, chat: &str) -> HashSet<String> {
        self.0.upgrade().map_or_else(HashSet::new, |owner| {
            owner.options.host.unsettled_queue_receipt_keys(chat)
        })
    }

    fn publish(
        &self,
        chat: &str,
        control: &StoredChatExecutionControlState,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owner()?;
        owner.queued_steers.observe(chat, control)?;
        owner.emit(CoordinatorEvent::ExecutionControlUpdated(chat, control))
    }

    fn input_accepted(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::InputAccepted(chat, None))
    }
}

#[async_trait(?Send)]
impl SteerInputDeliveryHost for CoordinatorPorts {
    fn is_shutting_down(&self) -> bool {
        self.0
            .upgrade()
            .is_none_or(|owner| owner.shutting_down.get())
    }

    async fn admit_input(
        &self,
        chat: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?.admit_user_input(chat, content, options).await
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .input_transcript
            .discard(chat, client_message_id)
    }
}

#[async_trait(?Send)]
impl QueuedSteerHost for CoordinatorPorts {
    async fn resolve_content(
        &self,
        input: QueuedSteerContent<'_>,
    ) -> ExecutionOperationResult<String> {
        self.owner()?
            .options
            .host
            .resolve_steer_content(input)
            .await
    }

    fn can_deliver(&self, chat: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|owner| !owner.shutting_down.get() && owner.options.host.chat_exists(chat))
    }

    fn request_drain(&self, chat: &str, context: &str) -> ExecutionOperationResult<()> {
        self.owner()?.request_drain(chat, context)
    }

    fn track_task(&self, task: LocalExecutionFuture<'static>) -> ExecutionOperationResult<()> {
        self.owner()?.track_dispatch(task);
        Ok(())
    }
}

#[async_trait(?Send)]
impl ControlInputDeliveryOptions for CoordinatorPorts {
    async fn capture_target(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>> {
        Ok(self
            .owner()?
            .steer_input
            .capture_control_target(chat, None)
            .await)
    }

    async fn deliver_steer(
        &self,
        chat: &str,
        content: &str,
        view: &str,
        target: &CapturedSteerTarget,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .steer_input
            .deliver_control(chat, content, view, target)
            .await
    }

    async fn schedule_run(
        &self,
        chat: &str,
        content: &str,
        view: &str,
        on_reserved: ControlRunReserved<'_>,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .schedule_control_run(chat, content, view, on_reserved)
            .await
    }
}

#[async_trait(?Send)]
impl AcceptedInputCoordinator for CoordinatorPorts {
    fn request_drain(&self, chat: &str, context: &str) -> ExecutionOperationResult<()> {
        self.owner()?.request_drain(chat, context)
    }

    fn reserve_direct(
        &self,
        chat: &str,
        turn: &TurnIdentity,
    ) -> ExecutionOperationResult<DirectTurnReservation> {
        self.owner()?.reserve_direct_turn(chat, turn)
    }

    fn checkpoint(&self, reservation: &DirectTurnReservation) -> ExecutionOperationResult<()> {
        self.owner()?
            .assert_direct_turn_reservation_active(reservation)?;
        check_admission(reservation)
    }

    fn has_matching_input(
        &self,
        chat: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?
            .input_transcript
            .has_matching(chat, content, options)
    }

    async fn admit_input(
        &self,
        chat: &str,
        content: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        SteerInputDeliveryHost::admit_input(self, chat, content, options).await
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        SteerInputDeliveryHost::discard_prepared_input(self, chat, client_message_id)
    }

    async fn release_direct(
        &self,
        reservation: &DirectTurnReservation,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .finish_direct(reservation, DirectOutcome::Released)
            .await
    }

    fn run_direct(
        self: Rc<Self>,
        reservation: DirectTurnReservation,
        content: String,
        options: RunAgentTurnOptions,
        dispatch: Option<DirectDispatch>,
        before_failure_release: Option<BeforeFailureRelease>,
    ) -> LocalExecutionFuture<'static> {
        Box::pin(async move {
            self.owner()?
                .run_direct(
                    &reservation,
                    &content,
                    options,
                    dispatch,
                    before_failure_release,
                )
                .await
        })
    }

    fn track_dispatch(&self, task: LocalExecutionFuture<'static>) -> ExecutionOperationResult<()> {
        self.owner()?.track_dispatch(task);
        Ok(())
    }

    async fn steer(
        &self,
        input: AcceptedSteerDelivery<'_>,
    ) -> ExecutionOperationResult<AcceptedSteerOutcome> {
        self.owner()?.steer_input.deliver(input).await
    }
}

#[async_trait(?Send)]
impl QueueDispatchCallbacks for CoordinatorPorts {
    fn can_dispatch(&self, chat: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|owner| owner.options.host.can_dispatch(chat))
    }

    fn is_shutting_down(&self) -> bool {
        SteerInputDeliveryHost::is_shutting_down(self)
    }

    fn register_queued(
        &self,
        chat: &str,
        content: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?.input_transcript.register_queued(
            chat,
            content,
            &UserInputAdmissionOptions::from_run_options(options, None),
        )
    }

    fn append_control_receipt(
        &self,
        chat: &str,
        entry: &StoredControlInputEntry,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .options
            .host
            .append_control_receipt(chat, entry)
    }

    fn is_control_input_view_current(
        &self,
        chat: &str,
        view: &str,
    ) -> ExecutionOperationResult<bool> {
        self.owner()?
            .options
            .host
            .is_control_input_view_current(chat, view)
    }

    fn discard_prepared_input(
        &self,
        chat: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        SteerInputDeliveryHost::discard_prepared_input(self, chat, client_message_id)
    }

    fn publish_idle(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.owner()?.emit(CoordinatorEvent::ChatIdle(chat))
    }

    fn publish_project_unavailable(
        &self,
        chat: &str,
        error: &DomainError,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::ProjectUnavailable(chat, error))
    }

    async fn wait_for_transcript_commit_dispatch(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .options
            .host
            .wait_for_transcript_commit_dispatch(chat)
            .await;
        Ok(())
    }

    async fn wait_for_terminal_enqueue(
        &self,
        chat: &str,
        run: &str,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .options
            .host
            .wait_for_terminal_enqueue(chat, run)
            .await;
        Ok(())
    }

    fn publish_turn_failed(
        &self,
        chat: &str,
        message: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::TurnFailed(chat, message, options))
    }

    fn publish_turn_started(&self, chat: &str, run_id: &str) -> ExecutionOperationResult<()> {
        self.owner()?
            .emit(CoordinatorEvent::TurnStarted(chat, run_id))
    }

    fn retire_attempt(
        &self,
        chat: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owner()?;
        owner.retire_attempt(chat, attempt, None)?;
        owner.ownership.request_drain(chat);
        owner.invalidate_processing(chat)
    }
}

#[async_trait(?Send)]
impl ChatExecutionCommands for ChatExecutionCoordinator {
    async fn delete_chat_queue_file(&self, chat: &str) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        let chat = chat.to_owned();
        self.owned_operation(Box::pin(async move {
            owner
                .locks
                .run_exclusive(
                    &format!("chat:{chat}"),
                    || {
                        let reason: AdmissionAbortReason = Rc::new(Box::new(
                            std::io::Error::other("Turn interrupted because the chat was deleted"),
                        ));
                        owner.ownership.clear_chat(&chat, &reason);
                        owner.queued_steers.forget(&chat);
                        owner.controls.delete_stored(&chat);
                        ready(())
                    },
                    None,
                )
                .await?;
            Ok(())
        }))
        .await
    }

    async fn schedule_direct_input(
        &self,
        input: AcceptedDirectInput,
    ) -> ExecutionOperationResult<DirectInputScheduleOutcome> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.schedule(input).await
        }))
        .await
    }

    async fn run_initial_input(&self, input: AcceptedDirectInput) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.run_initial(input).await
        }))
        .await
    }

    async fn schedule_direct_operation(
        &self,
        input: AcceptedDirectOperation,
    ) -> ExecutionOperationResult<()> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.schedule_operation(input).await
        }))
        .await
    }

    async fn enqueue_accepted(
        &self,
        input: AcceptedQueueCreate,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.enqueue(input).await
        }))
        .await
    }

    async fn replace_accepted(
        &self,
        input: AcceptedQueueReplace,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.replace(input).await
        }))
        .await
    }

    async fn delete_accepted(
        &self,
        input: AcceptedQueueDelete,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(
            async move { owner.accepted_input.delete(input).await },
        ))
        .await
    }

    async fn move_accepted(
        &self,
        input: AcceptedQueueMove,
    ) -> ExecutionOperationResult<QueueMoveResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.move_entry(input).await
        }))
        .await
    }

    async fn capture_steer_target(
        &self,
        chat: &str,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<CapturedSteerTarget>> {
        self.steer_input.capture_target(chat, Some(deadline)).await
    }

    async fn deliver_accepted_steer(
        &self,
        input: AcceptedSteerInput,
    ) -> ExecutionOperationResult<AcceptedSteerOutcome> {
        let owner = self.owned();
        self.owned_operation(Box::pin(
            async move { owner.accepted_input.steer(input).await },
        ))
        .await
    }

    async fn deliver_accepted_queue_entry_steer(
        &self,
        input: AcceptedQueueEntrySteer,
    ) -> ExecutionOperationResult<AcceptedQueueEntrySteerOutcome> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.steer_queue_entry(input).await
        }))
        .await
    }

    async fn enqueue_accepted_steer(
        &self,
        input: AcceptedQueueSteerCreate,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.enqueue_steer(input).await
        }))
        .await
    }

    async fn mark_accepted_queue_entry_steer(
        &self,
        input: AcceptedQueueEntrySteerMark,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let owner = self.owned();
        self.owned_operation(Box::pin(async move {
            owner.accepted_input.mark_queue_entry_steer(input).await
        }))
        .await
    }

    async fn recover_queue_entry_steer(
        &self,
        chat: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let owner = self.owned();
        let (chat, entry_id) = (chat.to_owned(), entry_id.to_owned());
        self.owned_operation(Box::pin(async move {
            owner
                .accepted_input
                .recover_queue_entry_steer(&chat, &entry_id)
                .await
        }))
        .await
    }

    async fn stop_active_turn(&self, chat: &str) -> ExecutionOperationResult<StopActiveTurnResult> {
        let owner = self.owned();
        let chat = chat.to_owned();
        self.owned_operation(Box::pin(async move { owner.stop(&chat).await }))
            .await
    }

    async fn interrupt_active_turn(&self, chat: &str) -> ExecutionOperationResult<ChatStopOutcome> {
        let owner = self.owned();
        let chat = chat.to_owned();
        self.owned_operation(Box::pin(async move {
            let result = owner
                .request_stop(&chat, ChatStopIntent::InterruptAndSend)
                .wait()
                .await;
            // Unlike its neighbours this exit needs no guard: owned_operation owns the future once
            // polled, and every outcome but an internal panic reaches this drain request.
            owner.request_drain(&chat, "interrupt")?;
            result
        }))
        .await
    }

    async fn abort_for_chat_deletion(&self, chat: &str) -> ExecutionOperationResult<bool> {
        self.ownership.enter_deletion_suppression(chat);
        let owner = self.owned();
        let chat = chat.to_owned();
        // Until retirement decides who holds the suppression, a panic or a dropped task rolls it
        // back; a satisfied Stop hands it to the deletion.
        let rollback = defer({
            let owner = owner.clone();
            let chat = chat.clone();
            move || owner.rollback_deletion_after_panic(&chat)
        });
        self.owned_operation(Box::pin(async move {
            let outcome = owner
                .request_stop(&chat, ChatStopIntent::ChatDeletion)
                .wait()
                .await;
            test_fault::maybe_panic("execution.deletion.abort.settle");
            let rolled_back = if outcome
                .as_ref()
                .is_ok_and(|outcome| is_stop_satisfied(*outcome))
            {
                Ok(())
            } else {
                owner.rollback_deletion(&chat)
            };
            rollback.disarm();
            rolled_back?;
            Ok(is_stop_satisfied(outcome?))
        }))
        .await
    }

    fn rollback_chat_deletion(&self, chat: &str) -> ExecutionOperationResult<()> {
        self.rollback_deletion(chat)
    }

    fn reserve_transcript_snapshot(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<TranscriptSnapshotReservation> {
        self.assert_unowned(chat)?;
        let mut reservation = self.ownership.reserve_transcript_snapshot(chat)?;
        reservation.release = Some(self.snapshot_release_guard(reservation.clone()));
        Ok(reservation)
    }

    fn replace_turn_with_transcript_snapshot_reservation(
        &self,
        chat: &str,
        turn: &TurnIdentity,
    ) -> Option<TranscriptSnapshotReservation> {
        ChatExecutionCoordinator::replace_turn_with_transcript_snapshot_reservation(
            self, chat, turn,
        )
    }

    async fn release_transcript_snapshot(
        &self,
        reservation: &TranscriptSnapshotReservation,
    ) -> ExecutionOperationResult<()> {
        let released = self.ownership.release_transcript_snapshot(reservation);
        if let Some(release) = &reservation.release {
            release.disarm();
        }
        released?;
        self.resume_after_snapshot(&reservation.chat_id)
    }

    async fn wait_for_dispatches(&self) -> ExecutionOperationResult<()> {
        ChatExecutionCoordinator::wait_for_dispatches(self).await
    }

    fn owns_execution(&self, chat_id: &str) -> bool {
        ChatExecutionCoordinator::owns_execution(self, chat_id)
    }

    async fn read_chat_execution_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionCoordinator::read_chat_execution_control(self, chat).await
    }

    fn with_chat_execution_control<'a, T: 'a>(
        &'a self,
        chat: &'a str,
        operation: impl FnOnce(StoredChatExecutionControlState) -> LocalExecutionFuture<'a, T> + 'a,
    ) -> LocalExecutionFuture<'a, T> {
        Box::pin(self.controls.with_control(chat, operation))
    }

    async fn clear_chat_queue(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.ownership.clear_abort_suppression(chat);
        self.ownership.consume_drain_request(chat);
        let control = self.controls.clear(chat).await?;
        self.request_drain(chat, "queue clear")?;
        Ok(control)
    }

    async fn discard_pending_chat_input(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        self.controls.discard_pending_input(chat).await
    }

    async fn pause_chat_queue(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        Ok(self.controls.pause(chat).await?.control)
    }

    async fn resume_chat_queue(
        &self,
        chat: &str,
        pause_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let result = self.controls.resume(chat, pause_id).await?;
        if result.changed {
            self.ownership.clear_abort_suppression(chat);
        }
        Ok(result.control)
    }

    async fn resume_and_drain(
        &self,
        chat: &str,
        pause_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        let control = self.resume_chat_queue(chat, pause_id).await?;
        self.request_drain(chat, "queue resume")?;
        Ok(control)
    }
}

#[async_trait(?Send)]
impl ChatExecutionQueries for ChatExecutionCoordinator {
    async fn read_chat_execution_control(
        &self,
        chat: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionCoordinator::read_chat_execution_control(self, chat).await
    }

    fn owns_execution(&self, chat_id: &str) -> bool {
        ChatExecutionCoordinator::owns_execution(self, chat_id)
    }

    fn is_chat_turn_reserved(&self, chat: &str) -> bool {
        self.query_state.is_chat_turn_reserved(chat)
    }

    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        self.query_state.get_turn_reserved_chat_ids()
    }

    fn is_chat_stop_in_flight(&self, chat: &str) -> bool {
        self.query_state.is_chat_stop_in_flight(chat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct DispatchLog(RefCell<Vec<String>>, Cell<bool>);

    impl garcon_base::log::Logger for DispatchLog {
        fn debug(&self, _: &str) {}
        fn info(&self, _: &str) {}
        fn warn(&self, _: &str) {}
        fn error(&self, message: &str) {
            assert!(!self.1.replace(false), "synthetic reporting panic");
            self.0.borrow_mut().push(message.into());
        }
    }

    struct UnusedPorts;

    impl ChatExecutionCoordinatorHost for UnusedPorts {
        fn chat_exists(&self, _: &str) -> bool {
            unreachable!()
        }
        fn can_dispatch(&self, _: &str) -> bool {
            unreachable!()
        }
        fn is_control_input_view_current(
            &self,
            _: &str,
            _: &str,
        ) -> ExecutionOperationResult<bool> {
            unreachable!()
        }
    }

    #[async_trait(?Send)]
    impl AgentTurnRunnerPort for UnusedPorts {
        async fn run_agent_turn(
            &self,
            _: &str,
            _: &str,
            _: RunAgentTurnOptions,
        ) -> ExecutionOperationResult<()> {
            unreachable!()
        }
        async fn capture_steer_target(
            &self,
            _: &str,
            _: Option<f64>,
        ) -> ExecutionOperationResult<Option<garcon_interface::services::AgentSteerTarget>>
        {
            unreachable!()
        }
        async fn steer_input(
            &self,
            _: &str,
            _: &str,
            _: &crate::session_types::AgentSteerOptions,
            _: Option<&garcon_interface::services::AgentSteerTarget>,
            _: PrepareSteerDelivery<'_>,
            _: Option<f64>,
        ) -> ExecutionOperationResult<garcon_interface::services::AgentSteerResult> {
            unreachable!()
        }
        async fn abort_session(&self, _: &str) -> ExecutionOperationResult<bool> {
            unreachable!()
        }
        fn is_chat_running(&self, _: &str) -> bool {
            unreachable!()
        }
    }

    #[async_trait(?Send)]
    impl AcceptedInputTranscriptPort for UnusedPorts {
        fn has_matching_input(
            &self,
            _: &str,
            _: &garcon_contract::chat_types::UserMessage,
            _: &UserInputAdmissionOptions,
        ) -> ExecutionOperationResult<bool> {
            unreachable!()
        }
        async fn admit_input(
            &self,
            _: &str,
            _: garcon_contract::chat_types::UserMessage,
            _: crate::accepted_input_transcript::IdentifiedUserInput<'_>,
        ) -> ExecutionOperationResult<crate::accepted_input_transcript::AcceptedInputTranscriptResult>
        {
            unreachable!()
        }
        fn admit_queued_input(
            &self,
            _: &str,
            _: garcon_contract::chat_types::UserMessage,
            _: crate::accepted_input_transcript::IdentifiedUserInput<'_>,
        ) -> ExecutionOperationResult<crate::accepted_input_transcript::AcceptedInputTranscriptResult>
        {
            unreachable!()
        }
        fn discard_prepared_input(&self, _: &str, _: Option<&str>) -> ExecutionOperationResult<()> {
            unreachable!()
        }
    }

    #[async_trait(?Send)]
    impl ProjectAdmissionPort for UnusedPorts {
        async fn assert_available(&self, _: &str, _: Option<f64>) -> ExecutionOperationResult<()> {
            unreachable!()
        }
    }

    impl QueuedAttachmentAdmissionPort for UnusedPorts {
        fn assert_supported(
            &self,
            _: &str,
            _: &[garcon_contract::ws_requests::AgentCommandImage],
        ) -> ExecutionOperationResult<()> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn reports_detached_dispatch_failures_once_and_does_not_report_waited_failures() {
        tokio::task::LocalSet::new()
            .run_until(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    assert_dispatch_reporting(),
                )
                .await
                .unwrap();
            })
            .await;
    }

    fn dispatch_fixture(log: Rc<DispatchLog>) -> Rc<ChatExecutionCoordinator> {
        use crate::chat_execution_control_repository::InMemoryChatExecutionControlRepository;
        use garcon_base::unhandled_rejection_policy::install_unhandled_rejection_policy;

        let ports = Rc::new(UnusedPorts);
        ChatExecutionCoordinator::new(
            ChatExecutionCoordinatorDeps {
                turn_runner: ports.clone(),
                input_transcript: ports.clone(),
                get_drain_options: Rc::new(|_| unreachable!()),
                controls: Rc::new(InMemoryChatExecutionControlRepository::new(
                    "fixture".into(),
                )),
                options: ChatExecutionCoordinatorOptions {
                    host: ports.clone(),
                    working_directory_settlement: None,
                    project_admission: ports.clone(),
                    attachment_admission: ports,
                    selection_admission_lock: Rc::new(KeyedLock::new()),
                    unhandled_rejections: Rc::new(install_unhandled_rejection_policy(log.clone())),
                },
            },
            Rc::new(garcon_js::clock::ManualClock::new(0)),
            || unreachable!(),
            || 0.0,
        )
    }

    async fn assert_dispatch_reporting() {
        let log = Rc::new(DispatchLog::default());
        let coordinator = dispatch_fixture(log.clone());
        for observed in [false, true] {
            let (release, held) = tokio::sync::oneshot::channel();
            coordinator.track_dispatch(Box::pin(async move {
                held.await.unwrap();
                Err("Synthetic dispatch failure".into())
            }));
            if observed {
                let mut observed_failure = std::pin::pin!(coordinator.wait_for_dispatches());
                assert!(futures::poll!(&mut observed_failure).is_pending());
                release.send(()).unwrap();
                assert_eq!(
                    observed_failure.await.unwrap_err().to_string(),
                    "Synthetic dispatch failure"
                );
            } else {
                let mut done = coordinator
                    .dispatch_tasks
                    .borrow()
                    .values()
                    .next()
                    .unwrap()
                    .done
                    .subscribe();
                release.send(()).unwrap();
                done.changed().await.unwrap();
            }
            assert_eq!(
                *log.0.borrow(),
                ["unhandled rejection (non-fatal): Synthetic dispatch failure"]
            );
        }
    }

    #[tokio::test]
    async fn a_cancelled_waiter_no_longer_counts_as_observing_task_failure() {
        let task = TrackedTask::<()>::new();
        let mut waiter = Box::pin(task.wait());
        assert!(futures::poll!(&mut waiter).is_pending());
        assert_eq!(task.waiters.get(), 1);
        drop(waiter);
        assert_eq!(task.waiters.get(), 0);
    }

    #[tokio::test]
    async fn shared_task_waiters_keep_the_domain_error_name_and_code() {
        let task = TrackedTask::<()>::new();
        task.done
            .send_replace(Some(Err(Rc::new(Box::new(DomainError::new_validation(
                "Synthetic invalid input",
            ))))));
        for _ in 0..2 {
            let error = task.wait().await.unwrap_err();
            let ErrorInput::Diagnostic(diagnostic) = execution_error_input(error.as_ref()) else {
                panic!("shared task error metadata was erased");
            };
            let metadata = diagnostic.diagnostic_metadata();
            assert_eq!(metadata.name, "ValidationDomainError");
            assert_eq!(metadata.code, Some(ErrorCode::VALIDATION_FAILED.as_str()));
            assert_eq!(error.to_string(), "Synthetic invalid input");
        }
    }

    #[tokio::test]
    async fn shared_task_waiters_keep_a_crate_specific_diagnostic() {
        let task = TrackedTask::<()>::new();
        task.done.send_replace(Some(Err(Rc::new(Box::new(
            crate::command_ledger::CommandLedgerError::InvalidTime(
                garcon_js::clock::InvalidTimeValue,
            ),
        )))));
        let error = task.wait().await.unwrap_err();
        let ErrorInput::Diagnostic(diagnostic) = execution_error_input(error.as_ref()) else {
            panic!("shared task error metadata was erased");
        };
        assert_eq!(diagnostic.diagnostic_metadata().name, "RangeError");
    }

    fn synthetic_panic() -> ExecutionOperationResult<()> {
        panic!("synthetic dispatch panic")
    }

    fn retained_dispatch(coordinator: &ChatExecutionCoordinator) -> Rc<TrackedTask<()>> {
        let tasks = coordinator.dispatch_tasks.borrow();
        assert_eq!(tasks.len(), 1);
        tasks.values().next().unwrap().clone()
    }

    async fn settled(task: &TrackedTask<()>) -> String {
        let mut done = task.done.subscribe();
        let result = done
            .wait_for(Option::is_some)
            .await
            .unwrap()
            .clone()
            .unwrap();
        result.unwrap_err().to_string()
    }

    #[tokio::test]
    async fn dispatch_prefix_and_continuation_panics_settle_tracked_waiters() {
        tokio::task::LocalSet::new()
            .run_until(async {
                tokio::time::timeout(std::time::Duration::from_secs(3), assert_dispatch_panics())
                    .await
                    .unwrap();
            })
            .await;
    }

    async fn assert_dispatch_panics() {
        let log = Rc::new(DispatchLog::default());
        let coordinator = dispatch_fixture(log.clone());

        coordinator.track_dispatch(Box::pin(async { synthetic_panic() }));
        let prefix = retained_dispatch(&coordinator);
        assert_eq!(settled(&prefix).await, "Internal server error");
        tokio::task::yield_now().await;
        assert!(coordinator.dispatch_tasks.borrow().is_empty());

        let (release, held) = tokio::sync::oneshot::channel();
        coordinator.track_dispatch(Box::pin(async move {
            held.await.unwrap();
            synthetic_panic()
        }));
        let continuation = retained_dispatch(&coordinator);
        let mut first = std::pin::pin!(coordinator.wait_for_dispatches());
        let mut second = std::pin::pin!(coordinator.wait_for_dispatches());
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        release.send(()).unwrap();
        assert_eq!(
            first.await.unwrap_err().to_string(),
            "Internal server error"
        );
        assert_eq!(
            second.await.unwrap_err().to_string(),
            "Internal server error"
        );
        assert_eq!(settled(&continuation).await, "Internal server error");
        assert!(coordinator.dispatch_tasks.borrow().is_empty());
        assert!(
            log.0.borrow().is_empty(),
            "a contained panic is not also a rejection"
        );

        log.1.set(true);
        coordinator.track_dispatch(Box::pin(async { Err("Synthetic dispatch failure".into()) }));
        let reporting = retained_dispatch(&coordinator);
        assert_eq!(settled(&reporting).await, "Internal server error");
        tokio::task::yield_now().await;
        assert!(coordinator.dispatch_tasks.borrow().is_empty());

        let fault = test_fault::arm_once("execution.dispatch.settle");
        let (release, held) = tokio::sync::oneshot::channel();
        coordinator.track_dispatch(Box::pin(async move {
            held.await.unwrap();
            Ok(())
        }));
        let mut waiter = std::pin::pin!(coordinator.wait_for_dispatches());
        assert!(futures::poll!(&mut waiter).is_pending());
        release.send(()).unwrap();
        assert_eq!(
            waiter.await.unwrap_err().to_string(),
            "Internal server error",
            "the task guard settles waiters when settlement itself panics"
        );
        drop(fault);
        tokio::task::yield_now().await;
        assert!(coordinator.dispatch_tasks.borrow().is_empty());

        coordinator.track_dispatch(Box::pin(async { Ok(()) }));
        coordinator.wait_for_dispatches().await.unwrap();
        assert!(log.0.borrow().is_empty());
    }

    #[tokio::test]
    async fn a_dispatch_dropped_before_its_task_runs_settles_its_waiters() {
        let coordinator = dispatch_fixture(Rc::new(DispatchLog::default()));
        let unpolled = tokio::task::LocalSet::new();
        let tracked = {
            let _entered = unpolled.enter();
            coordinator.track_dispatch(Box::pin(futures::future::pending()));
            retained_dispatch(&coordinator)
        };
        drop(unpolled);
        assert_eq!(settled(&tracked).await, "Internal server error");
        assert!(coordinator.dispatch_tasks.borrow().is_empty());
    }
}
