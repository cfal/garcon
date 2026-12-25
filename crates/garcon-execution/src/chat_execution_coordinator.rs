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
use garcon_base::{
    detached_failures::DetachedFailures,
    errors::{DiagnosticError, ErrorInput, ErrorMetadata},
    event_loop::microtask_hop,
    keyed_lock::KeyedLock,
    listener_set::ListenerSet,
    log::{Logger, ScopedLogger, create_logger},
    panic_containment::{
        PanicReport, contain_future, contain_sync, defer, spawn_contained, test_fault,
    },
    subscription::Subscription,
};
use garcon_contract::{
    agents::AgentExecutionPolicy,
    chat_id::ChatId,
    chat_stop::{ChatStopIntent, ChatStopOutcome, is_stop_satisfied},
    error_codes::ErrorCode,
};
use garcon_interface::{diagnostics::error_metadata, domain_error::DomainError};
use garcon_interface::{execution::AgentExecutionAdmission, producer::AgentRunFailureDetail};
use garcon_js::clock::Clock;
use indexmap::IndexMap;
use tokio::sync::{oneshot, watch};

use crate::{
    accepted_input_handler::{
        AcceptedInputCoordinator, AcceptedInputDeps, AcceptedInputHandler, AcceptedSteerDelivery,
        aggregate_failure,
    },
    accepted_input_transcript::{
        AcceptedInputTranscript, AcceptedInputTranscriptPort, QueuedInputTranscriptResult,
    },
    chat_execution_control_operations::{
        ChatExecutionControlOperations, ChatExecutionControlOperationsHost,
        QueueEntryMutationResult, QueueMoveResult, read_execution_control,
    },
    chat_execution_control_repository::ChatExecutionControlRepository,
    chat_execution_control_transitions::{
        FailurePauseCause, QueueCommandIdentity, QueueEntryInput,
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
    managed_operation::{DirectDispatchCertainty, ManagedStopOutcome},
    queue_drainer::{
        QueueDispatchCallbacks, QueueDispatchDeps, QueueDrainLedger, QueueDrainOptionsResolver,
        QueueDrainer,
    },
    queued_handoffs::QueuedHandoffs,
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
        WorkingDirectorySettlement, WorkingDirectorySettlementPort, interrupt_agent_turn,
        settle_agent_turn,
    },
    types::*,
};

mod direct_turn;
mod drain;
mod script_delivery;
pub use script_delivery::ScriptSteerFailure;
mod facets;
mod ports;
mod stop;
mod tracked_task;

use direct_turn::{DirectOutcome, check_admission};
use ports::CoordinatorPorts;
use tracked_task::{TrackedTask, TrackedTaskGuard};

#[async_trait(?Send)]
pub trait ChatExecutionCoordinatorHost {
    fn chat_exists(&self, chat_id: &str) -> bool;
    fn queue_settings_current(&self, _chat_id: &str) -> bool {
        true
    }
    fn can_dispatch(&self, chat_id: &str) -> bool;
    fn capture_queue_drain(
        &self,
        _chat_id: &str,
    ) -> ExecutionOperationResult<Option<QueueDrainLedger>> {
        Ok(None)
    }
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
    pub detached_failures: Rc<DetachedFailures>,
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
    StopRequested(&'a str),
    SessionStopped(
        &'a str,
        ChatStopOutcome,
        ChatStopIntent,
        Option<&'a TurnIdentity>,
    ),
    ChatIdle(&'a str),
    ProjectUnavailable(&'a str, &'a DomainError),
    TurnFailed(&'a str, &'a str, &'a RunAgentTurnOptions),
    DirectDispatchFailed(
        &'a str,
        &'a TurnIdentity,
        DirectDispatchCertainty,
        &'a AgentRunFailureDetail,
    ),
    TurnSettled(&'a str, &'a TurnIdentity),
    ProcessingInvalidated(&'a str, ProcessingInvalidation),
    InputAccepted(&'a str, Option<&'a str>),
    TurnStarted(&'a str, &'a str),
}

type Listener = dyn for<'a> Fn(CoordinatorEvent<'a>) -> ExecutionOperationResult<()>;

impl Copy for CoordinatorEvent<'_> {}
impl Clone for CoordinatorEvent<'_> {
    fn clone(&self) -> Self {
        *self
    }
}

#[derive(Debug)]
pub(crate) struct SharedCoordinatorError(pub(crate) AdmissionAbortReason);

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

fn shared_error(error: AdmissionAbortReason) -> Box<dyn Error> {
    Rc::try_unwrap(error).unwrap_or_else(|shared| Box::new(SharedCoordinatorError(shared)))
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
        read_execution_control(&*self.repository, &self.locks, chat)
            .await
            .map(|control| control.as_ref().clone())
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

pub struct ChatExecutionStartup(Rc<ExecutionReadState>);

impl ChatExecutionStartup {
    pub fn new(
        repository: Rc<dyn ChatExecutionControlRepository>,
        is_chat_running: impl Fn(&str) -> bool + 'static,
        new_id: impl Fn() -> String + 'static,
    ) -> Self {
        let new_id: Rc<dyn Fn() -> String> = Rc::new(new_id);
        let ownership = Rc::new(ExecutionOwnership::new({
            let new_id = new_id.clone();
            move || new_id()
        }));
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
    pub(crate) managed_observer:
        RefCell<Weak<crate::managed_operation::observer::ManagedTurnObserver>>,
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
    queued_handoffs: std::cell::OnceCell<Rc<QueuedHandoffs>>,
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

impl ChatExecutionCoordinator {
    pub fn managed_observer(
        &self,
    ) -> Option<Rc<crate::managed_operation::observer::ManagedTurnObserver>> {
        self.managed_observer.borrow().upgrade()
    }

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
                managed_observer: RefCell::default(),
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
                queued_handoffs: std::cell::OnceCell::new(),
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

    pub fn on_stop_requested(&self, callback: impl Fn(&str) + 'static) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::StopRequested(chat) = event {
                callback(chat);
            }
            Ok(())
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

    pub fn on_direct_dispatch_failed(
        &self,
        callback: impl Fn(
            &str,
            &TurnIdentity,
            DirectDispatchCertainty,
            &AgentRunFailureDetail,
        ) -> ExecutionOperationResult<()>
        + 'static,
    ) -> Subscription {
        self.listen(move |event| {
            if let CoordinatorEvent::DirectDispatchFailed(chat, turn, certainty, failure) = event {
                callback(chat, turn, certainty, failure)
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

    pub fn active_turn_id(&self, chat_id: &str) -> Option<String> {
        self.ownership.attempt(chat_id)?.identity().turn_id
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

    async fn owned_operation<T: 'static>(
        &self,
        operation: LocalExecutionFuture<'static, T>,
    ) -> ExecutionOperationResult<T> {
        let mut operation = Box::pin(contain_future("execution.owned_operation", operation));
        if let Poll::Ready(result) = poll_once(operation.as_mut()) {
            return self.execution_result(result);
        }
        let owner = self.owned();
        let errors = self.options.detached_failures.clone();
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
                .detached_failures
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
}

fn poll_once<F: Future + ?Sized>(task: Pin<&mut F>) -> Poll<F::Output> {
    task.poll(&mut Context::from_waker(Waker::noop()))
}

#[cfg(test)]
mod tests;
