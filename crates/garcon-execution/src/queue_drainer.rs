use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    keyed_lock::KeyedLock,
    log::{Logger, ScopedLogger, create_logger},
    panic_containment::{contain_sync, defer},
};
use garcon_interface::domain_error::{DomainError, DomainErrorKind};
use garcon_ledger::{
    contracts::TranscriptViewId,
    store::{LedgerKey, LedgerPin, TranscriptLedgerStore, in_ledger_callback},
};

use crate::{
    accepted_input_transcript::QueuedInputTranscriptResult,
    chat_execution_control_operations::{
        ChatExecutionControlOperations, ControlChangeResult, DequeuedTurn, DequeuedTurnAdmission,
    },
    chat_execution_control_transitions::{DequeuedTurnInput, FailurePauseCause},
    control_state::{
        StoredChatExecutionControlState, StoredControlInputEntry, StoredQueueEntry,
        StoredQueueEntryStatus, has_pending_turn_input, next_queued_turn,
    },
    execution_attempt::QueueExecutionAttempt,
    execution_errors::{execution_domain_error, is_recoverable_preamble_admission_error},
    execution_ownership::ExecutionOwnership,
    session_types::RunAgentTurnOptions,
    turn_finalization_tracker::QueuedTurnFinalizationOutcome,
    turn_identity::TurnCommandType,
    types::{
        AgentTurnRunnerPort, DrainSuppressionReason, ExecutionOperationResult,
        LocalExecutionFuture, PreparedTurnLedger, ProjectAdmissionPort,
        QueuedAttachmentAdmissionPort, execution_turn_identity,
    },
};

pub type QueueDequeueAdmission<'a> =
    Box<dyn FnOnce(&DequeuedTurnInput) -> ExecutionOperationResult<DequeuedTurnAdmission> + 'a>;
pub type SelectionAdmissionOperation<'a> =
    Box<dyn FnOnce() -> LocalExecutionFuture<'a, Option<DequeuedTurn>> + 'a>;
pub(crate) type QueueDrainOptionsResolver =
    dyn Fn(&str) -> ExecutionOperationResult<RunAgentTurnOptions>;

#[async_trait(?Send)]
pub trait QueueSelectionAdmission {
    async fn run_selection_admission_exclusive(
        &self,
        chat_id: &str,
        operation: SelectionAdmissionOperation<'_>,
    ) -> ExecutionOperationResult<Option<DequeuedTurn>>;
}

#[async_trait(?Send)]
impl QueueSelectionAdmission for KeyedLock {
    async fn run_selection_admission_exclusive(
        &self,
        chat_id: &str,
        operation: SelectionAdmissionOperation<'_>,
    ) -> ExecutionOperationResult<Option<DequeuedTurn>> {
        self.run_exclusive(&format!("chat:{chat_id}"), operation, None)
            .await?
    }
}

#[async_trait(?Send)]
pub trait QueueDispatchControls {
    async fn read(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<Rc<StoredChatExecutionControlState>>;
    async fn pause_for_unavailable_project(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<ControlChangeResult>;
    async fn pause_after_failure(
        &self,
        chat_id: &str,
        cause: &FailurePauseCause,
    ) -> ExecutionOperationResult<()>;
    async fn dequeue_next_turn(
        &self,
        chat_id: &str,
        admit: QueueDequeueAdmission<'_>,
    ) -> ExecutionOperationResult<Option<DequeuedTurn>>;
}

#[async_trait(?Send)]
impl QueueDispatchControls for ChatExecutionControlOperations {
    async fn read(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<Rc<StoredChatExecutionControlState>> {
        ChatExecutionControlOperations::read(self, chat_id).await
    }

    async fn pause_for_unavailable_project(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<ControlChangeResult> {
        ChatExecutionControlOperations::pause_for_unavailable_project(self, chat_id).await
    }

    async fn pause_after_failure(
        &self,
        chat_id: &str,
        cause: &FailurePauseCause,
    ) -> ExecutionOperationResult<()> {
        ChatExecutionControlOperations::pause_after_failure(self, chat_id, cause).await
    }

    async fn dequeue_next_turn(
        &self,
        chat_id: &str,
        admit: QueueDequeueAdmission<'_>,
    ) -> ExecutionOperationResult<Option<DequeuedTurn>> {
        ChatExecutionControlOperations::dequeue_next_turn(self, chat_id, admit).await
    }
}

#[async_trait(?Send)]
pub trait QueueDispatchCallbacks {
    fn queued_owner_differs(
        &self,
        _chat: &str,
        _target: &crate::control_state::StoredQueueOwner,
    ) -> bool {
        false
    }
    fn queue_settings_current(&self, _chat_id: &str) -> bool {
        true
    }
    fn can_dispatch(&self, _chat_id: &str) -> bool {
        true
    }
    fn is_shutting_down(&self) -> bool;
    fn register_queued(
        &self,
        chat_id: &str,
        content: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<bool>;
    fn register_queued_with_view(
        &self,
        chat_id: &str,
        content: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<QueuedInputTranscriptResult> {
        Ok(QueuedInputTranscriptResult {
            inserted: self.register_queued(chat_id, content, options)?,
            view: None,
        })
    }
    fn append_control_receipt(
        &self,
        chat_id: &str,
        entry: &StoredControlInputEntry,
    ) -> ExecutionOperationResult<()>;
    fn is_control_input_view_current(
        &self,
        chat_id: &str,
        view_id: &str,
    ) -> ExecutionOperationResult<bool>;
    fn discard_prepared_input(
        &self,
        chat_id: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()>;
    fn publish_idle(&self, chat_id: &str) -> ExecutionOperationResult<()>;
    fn publish_project_unavailable(
        &self,
        chat_id: &str,
        error: &DomainError,
    ) -> ExecutionOperationResult<()>;
    async fn wait_for_transcript_commit_dispatch(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<()>;
    async fn wait_for_terminal_enqueue(
        &self,
        _chat_id: &str,
        _run_id: &str,
    ) -> ExecutionOperationResult<()> {
        Ok(())
    }
    fn publish_turn_failed(
        &self,
        chat_id: &str,
        message: &str,
        options: &RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()>;
    fn publish_turn_started(&self, chat_id: &str, run_id: &str) -> ExecutionOperationResult<()>;
    fn retire_attempt(
        &self,
        chat_id: &str,
        attempt: &Rc<QueueExecutionAttempt>,
    ) -> ExecutionOperationResult<()>;
}

pub struct QueueDispatchDeps {
    pub ownership: Rc<ExecutionOwnership>,
    pub controls: Rc<dyn QueueDispatchControls>,
    pub turn_runner: Rc<dyn AgentTurnRunnerPort>,
    pub get_drain_options: Box<QueueDrainOptionsResolver>,
    pub selection_admission: Rc<dyn QueueSelectionAdmission>,
    pub project_admission: Rc<dyn ProjectAdmissionPort>,
    pub attachment_admission: Rc<dyn QueuedAttachmentAdmissionPort>,
    pub callbacks: Rc<dyn QueueDispatchCallbacks>,
}

pub struct QueueDrainLedger {
    ledger: Rc<TranscriptLedgerStore>,
    key: LedgerKey,
}

impl QueueDrainLedger {
    pub fn capture(
        ledger: Rc<TranscriptLedgerStore>,
        chat: &str,
    ) -> ExecutionOperationResult<Self> {
        let key = ledger.capture_chat_key(chat)?;
        Ok(Self { ledger, key })
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Queue dispatch halted before admission")]
struct QueueDispatchHalted;

#[derive(Debug, thiserror::Error)]
#[error("Queue changed while preparing a control entry")]
struct RecheckQueuedProject;

#[derive(Debug, thiserror::Error)]
#[error("Queued input admission did not produce dispatch options")]
struct MissingDispatchOptions;

#[derive(Debug, thiserror::Error)]
#[error("Queued turn needs an agent handoff")]
struct QueueHandoffRequired(String);

pub struct QueueDrainer {
    deps: QueueDispatchDeps,
    new_id: Box<dyn Fn() -> String>,
    logger: ScopedLogger,
}

impl QueueDrainer {
    pub fn new(deps: QueueDispatchDeps, new_id: impl Fn() -> String + 'static) -> Self {
        Self {
            deps,
            new_id: Box::new(new_id),
            logger: create_logger("queue-dispatch"),
        }
    }

    fn should_halt(&self, chat_id: &str) -> bool {
        let deps = &self.deps;
        deps.callbacks.is_shutting_down()
            || !deps.callbacks.queue_settings_current(chat_id)
            || deps
                .ownership
                .has_suppression(chat_id, DrainSuppressionReason::Abort)
            || deps
                .ownership
                .has_suppression(chat_id, DrainSuppressionReason::Deletion)
            || deps
                .ownership
                .has_suppression(chat_id, DrainSuppressionReason::ManualStop)
            || deps.ownership.has_direct(chat_id)
            || deps.turn_runner.is_chat_running(chat_id)
    }

    pub(crate) fn handoff_head<'a>(
        &self,
        chat: &str,
        control: &'a StoredChatExecutionControlState,
    ) -> Option<&'a str> {
        next_queued_turn(control)
            .filter(|entry| self.needs_handoff(chat, entry))
            .map(|entry| entry.id.as_str())
    }

    fn needs_handoff(&self, chat: &str, entry: &StoredQueueEntry) -> bool {
        entry
            .owner
            .as_ref()
            .is_some_and(|target| self.deps.callbacks.queued_owner_differs(chat, target))
    }

    pub async fn run(
        &self,
        chat_id: &str,
        ledger: Option<&QueueDrainLedger>,
    ) -> ExecutionOperationResult<Option<String>> {
        let QueueDispatchDeps {
            ownership,
            controls,
            callbacks,
            ..
        } = &self.deps;
        while !self.should_halt(chat_id) {
            if let Some(lingering) = ownership.attempt(chat_id) {
                let control = controls.read(chat_id).await?;
                if !has_pending_turn_input(&control) {
                    return Ok(None);
                }
                lingering.wait_until_settled().await;
                continue;
            }
            let pending = controls.read(chat_id).await?;
            if !has_pending_turn_input(&pending) || pending.pause.is_some() {
                callbacks.publish_idle(chat_id)?;
                return Ok(None);
            }
            if pending
                .entries
                .iter()
                .any(|entry| entry.status == StoredQueueEntryStatus::Steering)
                || self.should_halt(chat_id)
            {
                return Ok(None);
            }
            if let Some(entry) = self.handoff_head(chat_id, &pending) {
                return Ok(Some(entry.to_owned()));
            }
            if !callbacks.can_dispatch(chat_id) {
                return Ok(None);
            }
            let mut admission = QueueAdmissionState::default();
            if !pending.entries.is_empty() {
                match self
                    .deps
                    .project_admission
                    .resolve_available(chat_id, None)
                    .await
                {
                    Ok(path) => admission.project_path = Some(path),
                    Err(error) => {
                        let Some(project_error) =
                            execution_domain_error(error.as_ref()).filter(|error| {
                                matches!(error.kind, DomainErrorKind::ProjectUnavailable { .. })
                            })
                        else {
                            return Err(error);
                        };
                        if self.should_halt(chat_id) {
                            return Ok(None);
                        }
                        let paused = controls.pause_for_unavailable_project(chat_id).await?;
                        if !paused.changed {
                            continue;
                        }
                        callbacks.publish_project_unavailable(chat_id, project_error)?;
                        return Ok(None);
                    }
                }
            }
            if self.should_halt(chat_id) {
                return Ok(None);
            }

            let mut options = None;
            let mut prepared = None;
            let result = self
                .deps
                .selection_admission
                .run_selection_admission_exclusive(
                    chat_id,
                    {
                        let (options, admission, prepared) =
                            (&mut options, &mut admission, &mut prepared);
                        Box::new(move || Box::pin(async move {
                            let pin = if let Some(ledger) = ledger {
                                if self.should_halt(chat_id) {
                                    return Err(QueueDispatchHalted.into());
                                }
                                let pin = ledger.ledger.ensure_open_pinned(&ledger.key).await?;
                                if self.should_halt(chat_id) {
                                    return Err(QueueDispatchHalted.into());
                                }
                                Some(pin)
                            } else {
                                None
                            };
                            controls.dequeue_next_turn(chat_id, Box::new(move |input| {
                                in_ledger_callback(|| {
                                    let result = self.admit_dequeue(
                                        chat_id,
                                        input,
                                        options,
                                        admission,
                                        ledger.zip(pin.as_ref()),
                                    )?;
                                    if matches!(result, DequeuedTurnAdmission::Inserted)
                                        && let Some((ledger, pin)) = ledger.zip(pin)
                                    {
                                        let view = admission.view.take().ok_or_else(|| {
                                            format!("Admitted queue input has no view proof for {chat_id}")
                                        })?;
                                        *prepared = Some(PreparedTurnLedger {
                                            key: ledger.key.clone(),
                                            pin,
                                            view,
                                        });
                                    }
                                    Ok(result)
                                })
                            })).await
                        }))
                    },
                )
                .await;
            let mut result = match result {
                Err(error) if error.is::<RecheckQueuedProject>() => continue,
                Err(error) if error.is::<QueueDispatchHalted>() => return Ok(None),
                Err(error) => {
                    let error = match error.downcast::<QueueHandoffRequired>() {
                        Ok(handoff) => return Ok(Some(handoff.0)),
                        Err(error) => error,
                    };
                    if let (Some(entry_id), Some(options)) =
                        (admission.validation_entry_id, options.as_ref())
                    {
                        if execution_domain_error(error.as_ref())
                            .is_some_and(|domain| domain.retryable)
                        {
                            return Ok(None);
                        }
                        let message = error.to_string();
                        self.logger.warn(&format!("queue: queued input does not match the current selection: {chat_id}/{entry_id}: {message}"));
                        controls
                            .pause_after_failure(
                                chat_id,
                                &FailurePauseCause::QueuedTurnFailed { entry_id },
                            )
                            .await?;
                        callbacks
                            .wait_for_transcript_commit_dispatch(chat_id)
                            .await?;
                        callbacks.publish_turn_failed(chat_id, &message, options)?;
                        return Ok(None);
                    }
                    if admission.input_inserted {
                        callbacks.discard_prepared_input(
                            chat_id,
                            options
                                .as_ref()
                                .and_then(|options| options.client_message_id.as_deref()),
                        )?;
                    }
                    return Err(error);
                }
                Ok(Some(result)) => result,
                Ok(None) => {
                    let control = controls.read(chat_id).await?;
                    if !has_pending_turn_input(&control) {
                        callbacks.publish_idle(chat_id)?;
                    }
                    return Ok(None);
                }
            };
            let options = options.ok_or(MissingDispatchOptions)?;
            if let Some(failure) = admission.failure {
                let code = execution_domain_error(failure.as_ref())
                    .map_or("UNKNOWN", |error| error.code.as_str());
                self.logger.warn(&format!(
                    "queue: queued turn rejected before admission: {chat_id}/{}: {code}",
                    entry_id(&result.input)
                ));
                callbacks
                    .wait_for_transcript_commit_dispatch(chat_id)
                    .await?;
                callbacks.publish_turn_failed(chat_id, &failure.to_string(), &options)?;
                continue;
            }
            if !result.inserted {
                continue;
            }
            if let Some(text) = admission.refreshed
                && let DequeuedTurnInput::Control { entry } = &mut result.input
            {
                entry.input.content = text;
            }
            let client_message_id = options.client_message_id.clone();
            let user_input = matches!(result.input, DequeuedTurnInput::User { .. });
            let discard_after_panic = defer(|| {
                if user_input {
                    self.discard_after_panic(chat_id, client_message_id.as_deref());
                }
            });
            let dispatch = self
                .dispatch_dequeued(chat_id, &result.input, options, prepared)
                .await;
            discard_after_panic.disarm();
            if user_input {
                callbacks.discard_prepared_input(chat_id, client_message_id.as_deref())?;
            }
            if !dispatch? {
                return Ok(None);
            }
        }
        Ok(None)
    }

    fn admit_dequeue(
        &self,
        chat_id: &str,
        input: &DequeuedTurnInput,
        options: &mut Option<RunAgentTurnOptions>,
        admission: &mut QueueAdmissionState,
        managed: Option<(&QueueDrainLedger, &LedgerPin)>,
    ) -> ExecutionOperationResult<DequeuedTurnAdmission> {
        if self.should_halt(chat_id) {
            return Err(Box::new(QueueDispatchHalted));
        }
        if let DequeuedTurnInput::User { entry } = input {
            if self.needs_handoff(chat_id, entry) {
                return Err(Box::new(QueueHandoffRequired(entry.id.clone())));
            }
            if admission.project_path.is_none() {
                return Err(Box::new(RecheckQueuedProject));
            }
        }
        let callbacks = &self.deps.callbacks;
        if !callbacks.can_dispatch(chat_id) {
            return Err(Box::new(QueueDispatchHalted));
        }
        let turn = options.insert(options_for_turn(
            (self.deps.get_drain_options)(chat_id)?,
            input,
            &*self.new_id,
        ));
        if turn
            .workflow_control_guard
            .as_ref()
            .is_some_and(|guard| !guard.is_current())
        {
            return Ok(DequeuedTurnAdmission::Discarded);
        }
        callbacks.publish_turn_started(
            chat_id,
            turn.turn_id.as_deref().expect("dequeue assigned a turn id"),
        )?;
        match input {
            DequeuedTurnInput::Control { entry } => {
                if entry
                    .script_guard
                    .as_ref()
                    .is_some_and(|guard| !guard.is_current())
                {
                    return Ok(DequeuedTurnAdmission::Discarded);
                }
                let mut current = callbacks
                    .is_control_input_view_current(chat_id, &entry.input.transcript_view_id)?;
                if current && let Some((ledger, pin)) = managed {
                    admission.view = ledger
                        .ledger
                        .current_view_for_pin(&ledger.key, pin)?
                        .filter(|view| view.view_id.as_str() == entry.input.transcript_view_id)
                        .map(|view| view.view_id);
                    current = admission.view.is_some();
                }
                if !current {
                    self.logger.debug(&format!(
                        "queue: discarded stale control input: {chat_id}/{}",
                        entry.id
                    ));
                    return Ok(DequeuedTurnAdmission::Discarded);
                }
                if entry.input.inter_agent_message.is_some() {
                    if let Some(guard) = turn.script_control_guard.as_mut() {
                        admission.refreshed = guard.refresh_reply()?;
                    }
                    let content = admission
                        .refreshed
                        .as_deref()
                        .unwrap_or(&entry.input.content);
                    let result = callbacks.register_queued_with_view(chat_id, content, turn)?;
                    admission.input_inserted = result.inserted;
                    admission.view = result.view;
                    return Ok(if result.inserted {
                        DequeuedTurnAdmission::Inserted
                    } else {
                        DequeuedTurnAdmission::AlreadyCommitted
                    });
                }
                callbacks.append_control_receipt(chat_id, entry)?;
                admission.input_inserted = true;
                Ok(DequeuedTurnAdmission::Inserted)
            }
            DequeuedTurnInput::User { entry } => {
                admission.validation_entry_id = Some(entry.id.clone());
                if let Some(pinned) = entry
                    .owner
                    .as_ref()
                    .and_then(|owner| owner.project_path.as_ref())
                    && admission.project_path.as_ref() != Some(pinned)
                {
                    return Err(DomainError::new(
                        garcon_contract::error_codes::ErrorCode::PROJECT_PATH_CHANGED,
                        "The queued message's pinned folder now resolves elsewhere. Remove the queued message and choose its folder again.",
                        409, false,
                    ).into());
                }
                if !entry.images.is_empty() {
                    self.deps
                        .attachment_admission
                        .assert_supported(chat_id, &entry.images)?;
                }
                admission.validation_entry_id = None;
                match callbacks.register_queued_with_view(chat_id, &entry.content, turn) {
                    Ok(result) => {
                        admission.input_inserted = result.inserted;
                        admission.view = result.view;
                        Ok(if result.inserted {
                            DequeuedTurnAdmission::Inserted
                        } else {
                            DequeuedTurnAdmission::AlreadyCommitted
                        })
                    }
                    Err(error) if is_recoverable_preamble_admission_error(error.as_ref()) => {
                        admission.failure = Some(error);
                        Ok(DequeuedTurnAdmission::Discarded)
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    pub(crate) async fn fail_handoff(
        &self,
        chat: &str,
        entry: &StoredQueueEntry,
        error: &dyn std::error::Error,
    ) -> ExecutionOperationResult<()> {
        let options = options_for_turn(
            RunAgentTurnOptions::default(),
            &DequeuedTurnInput::User {
                entry: entry.clone(),
            },
            &*self.new_id,
        );
        self.deps
            .callbacks
            .wait_for_transcript_commit_dispatch(chat)
            .await?;
        if self.deps.callbacks.is_shutting_down() {
            return Ok(());
        }
        if let Some(run_id) = &options.turn_id {
            self.deps.callbacks.publish_turn_started(chat, run_id)?;
        }
        self.deps
            .callbacks
            .publish_turn_failed(chat, &error.to_string(), &options)
    }

    fn discard_after_panic(&self, chat_id: &str, client_message_id: Option<&str>) {
        let discarded = contain_sync("execution.drain.discard", || {
            self.deps
                .callbacks
                .discard_prepared_input(chat_id, client_message_id)
        });
        match discarded {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let _ = contain_sync("execution.drain.discard.log", || {
                    self.logger.warn(&format!(
                        "queue: prepared input cleanup failed: {chat_id}: {error}"
                    ));
                });
            }
            Err(report) => report.log_with(
                &self.logger,
                "queue: prepared input cleanup failed",
                &[("chatId", serde_json::Value::String(chat_id.to_owned()))],
            ),
        }
    }

    async fn dispatch_dequeued(
        &self,
        chat_id: &str,
        input: &DequeuedTurnInput,
        mut options: RunAgentTurnOptions,
        prepared: Option<PreparedTurnLedger>,
    ) -> ExecutionOperationResult<bool> {
        let deps = &self.deps;
        let user_entry_id = match input {
            DequeuedTurnInput::User { entry } => Some(entry.id.clone()),
            DequeuedTurnInput::Control { .. } => None,
        };
        let identity =
            execution_turn_identity(&options.identity()).expect("dequeue assigned a turn identity");
        let run_id = identity
            .turn_id
            .clone()
            .expect("dequeue assigned a turn id");
        let attempt = Rc::new(QueueExecutionAttempt::new(identity, user_entry_id.clone()));
        options.execution_admission = Some(
            deps.ownership
                .install_attempt(chat_id, Rc::clone(&attempt))?,
        );
        let finalization = deps.ownership.begin_finalization(chat_id, &run_id)?;
        if let Some(entry_id) = user_entry_id {
            deps.ownership.set_active_drain_entry(chat_id, &entry_id)?;
        }
        if deps.callbacks.is_shutting_down() {
            finalization.settle(QueuedTurnFinalizationOutcome::NotCommitted);
            deps.callbacks.retire_attempt(chat_id, &attempt)?;
            return Ok(false);
        }
        finalization.settle(QueuedTurnFinalizationOutcome::Committed);
        attempt.mark_launching();
        self.run_entry(chat_id, &run_id, input, options, &attempt, prepared)
            .await
    }

    async fn run_entry(
        &self,
        chat_id: &str,
        run_id: &str,
        input: &DequeuedTurnInput,
        options: RunAgentTurnOptions,
        attempt: &Rc<QueueExecutionAttempt>,
        prepared: Option<PreparedTurnLedger>,
    ) -> ExecutionOperationResult<bool> {
        let result = self
            .run_provider(
                chat_id,
                run_id,
                content(input),
                options.clone(),
                attempt,
                prepared,
            )
            .await;
        let Err(error) = result else {
            return Ok(true);
        };
        if attempt.is_settled() {
            return Ok(true);
        }
        if attempt.has_terminal_commit() {
            self.wait_for_terminal_enqueue(chat_id, attempt).await?;
            return Ok(false);
        }
        let message = error.to_string();
        self.logger.error(&format!(
            "queue: queued turn failed: {chat_id}/{}: {message}",
            entry_id(input)
        ));
        let callbacks = &self.deps.callbacks;
        callbacks
            .wait_for_transcript_commit_dispatch(chat_id)
            .await?;
        if attempt.is_settled() {
            return Ok(true);
        }
        if attempt.has_terminal_commit() {
            self.wait_for_terminal_enqueue(chat_id, attempt).await?;
            return Ok(false);
        }
        if let Some(script) = managed_reply(&options) {
            script.dispatch_failed(run_id);
        }
        if let DequeuedTurnInput::User { entry } = input {
            self.deps
                .controls
                .pause_after_failure(
                    chat_id,
                    &FailurePauseCause::QueuedTurnFailed {
                        entry_id: entry.id.clone(),
                    },
                )
                .await?;
        }
        callbacks.publish_turn_failed(chat_id, &message, &options)?;
        if !attempt.is_settled() && !self.deps.turn_runner.is_chat_running(chat_id) {
            callbacks.retire_attempt(chat_id, attempt)?;
        }
        Ok(matches!(input, DequeuedTurnInput::Control { .. }))
    }

    async fn wait_for_terminal_enqueue(
        &self,
        chat_id: &str,
        attempt: &QueueExecutionAttempt,
    ) -> ExecutionOperationResult<()> {
        if let Some(run) = attempt.identity().turn_id.as_deref() {
            self.deps
                .callbacks
                .wait_for_terminal_enqueue(chat_id, run)
                .await?;
        }
        Ok(())
    }

    async fn run_provider(
        &self,
        chat_id: &str,
        run_id: &str,
        content: &str,
        options: RunAgentTurnOptions,
        attempt: &Rc<QueueExecutionAttempt>,
        prepared: Option<PreparedTurnLedger>,
    ) -> ExecutionOperationResult<()> {
        let runner = Rc::clone(&self.deps.turn_runner);
        let mut options = options;
        if let Some(script) = managed_reply(&options) {
            script.launch(run_id)?;
        }
        let text = match options.script_control_guard.as_mut() {
            Some(guard) => guard.refresh_reply()?.unwrap_or_else(|| content.to_owned()),
            None => content.to_owned(),
        };
        let chat_id = chat_id.to_owned();
        let mut run = Box::pin(async move {
            match prepared {
                Some(ledger) => runner.run_prepared_agent_turn(&text, options, ledger).await,
                None => runner.run_agent_turn(&chat_id, &text, options).await,
            }
        });
        tokio::select! {
            biased;
            result = &mut run => result,
            () = attempt.wait_until_settled() => {
                tokio::task::spawn_local(async move { let _ = run.await; });
                Ok(())
            }
        }
    }
}

#[derive(Default)]
struct QueueAdmissionState {
    refreshed: Option<String>,
    input_inserted: bool,
    view: Option<TranscriptViewId>,
    failure: Option<Box<dyn Error>>,
    validation_entry_id: Option<String>,
    project_path: Option<String>,
}

fn managed_reply(
    options: &RunAgentTurnOptions,
) -> Option<&crate::managed_operation::observer::ManagedScript> {
    options
        .script_control_guard
        .as_ref()?
        .managed_script
        .as_deref()
}

fn options_for_turn(
    mut options: RunAgentTurnOptions,
    input: &DequeuedTurnInput,
    new_id: &dyn Fn() -> String,
) -> RunAgentTurnOptions {
    let submission = match input {
        DequeuedTurnInput::User { entry } => entry.submission.as_ref(),
        DequeuedTurnInput::Control { .. } => None,
    };
    options.client_request_id = Some(new_id());
    options.client_message_id =
        Some(submission.map_or_else(new_id, |submission| submission.client_message_id.clone()));
    options.turn_id = Some(new_id());
    options.script_profile =
        submission.map_or_else(Default::default, |submission| submission.script_profile);
    match input {
        DequeuedTurnInput::Control { entry } => {
            options.script_control_guard = entry.script_guard.clone();
            options.literal_script_reply = entry.script_guard.is_some();
            if let Some(guard) = &entry.script_guard {
                (options.script_profile, options.managed_script_origin) = guard.provenance();
            }
            options.transcript_view_id = Some(entry.input.transcript_view_id.clone());
            options.inter_agent_message = entry.input.inter_agent_message.clone();
            options.command_type = Some(TurnCommandType::AgentRun);
            options.created_at = Some(entry.input.created_at.clone());
        }
        DequeuedTurnInput::User { entry } => {
            if let Some(submission) = submission {
                options.transcript_view_id = Some(submission.transcript_view_id.clone());
                if let Some(ordinals) = submission
                    .excluded_resend_ordinals
                    .as_ref()
                    .filter(|ordinals| !ordinals.is_empty())
                {
                    options.excluded_resend_ordinals = Some(ordinals.clone());
                }
            }
            if !entry.images.is_empty() {
                options.images = Some(entry.images.clone());
            }
            options.created_at = Some(entry.created_at.clone());
        }
    }
    options
}

fn entry_id(input: &DequeuedTurnInput) -> &str {
    match input {
        DequeuedTurnInput::User { entry } => &entry.id,
        DequeuedTurnInput::Control { entry } => &entry.id,
    }
}

fn content(input: &DequeuedTurnInput) -> &str {
    match input {
        DequeuedTurnInput::User { entry } => &entry.content,
        DequeuedTurnInput::Control { entry } => &entry.input.content,
    }
}

#[cfg(test)]
mod tests;
