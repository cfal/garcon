use std::{collections::HashSet, error::Error, future::Future, rc::Rc};

use garcon_base::{
    keyed_lock::KeyedLock,
    log::{Logger, ScopedLogger, create_logger},
};
use garcon_contract::{
    error_codes::ErrorCode,
    queue_state::{AutomaticQueuePauseKind, PendingSteerOutcome},
};
use garcon_interface::domain_error::DomainError;
use garcon_js::clock::{Clock, to_iso_string};
use serde::Serialize;

use crate::{
    chat_execution_control_repository::ChatExecutionControlRepository,
    chat_execution_control_transitions::{
        ControlTransition, DeleteQueueEntryInput, DequeuedTurnInput, FailurePauseCause,
        MoveQueueEntryInput, ObservedQueueEntry, QueueCommandIdentity, QueueEntryInput,
        QueueMutationValue, QueuedSteerInput, ReplaceQueueEntryInput, RequeueAndPauseInput,
        ReservedQueueSteer, TransitionContext, TransitionOutcome, clear_queue, consume_queue_steer,
        create_queue_entry, create_queued_steer, delete_queue_entry, dequeue_next_turn,
        discard_pending_input, enqueue_control_input, mark_queue_entry_steer, move_queue_entry,
        pause_after_failure, pause_queue, release_queue_steer, replace_queue_entry,
        requeue_and_pause, reserve_pending_steer, reserve_queue_steer, resume_queue,
    },
    control_state::{
        QueueOwnerPlan, StoredChatExecutionControlState, StoredControlInput,
        StoredControlInputEntry, StoredQueueEntry, StoredQueueEntryStatus,
        StoredQueueSubmissionIdentity, has_pending_turn_input, next_queued_turn,
    },
    queued_handoffs::{assert_queue_destination, returns_to_source},
    types::{
        ControlTransitionError, ExecutionOperationResult, ProjectAdmissionPort,
        QueueCommandMutationResult, QueueEntryMutationCode, QueueEntryMutationError,
        QueuedAttachmentAdmissionPort, transition_error,
    },
};

fn erase_transition_error(error: ControlTransitionError) -> Box<dyn Error> {
    match error {
        ControlTransitionError::Domain(error) => Box::new(error),
        ControlTransitionError::Mutation(error) => Box::new(error),
        ControlTransitionError::Pause(error) => Box::new(error),
    }
}

pub trait ChatExecutionControlOperationsHost {
    fn current_queue_owner(
        &self,
        _chat: &str,
    ) -> Option<garcon_contract::chat_command_contracts::AgentHandoffTarget> {
        None
    }

    fn reconcile_queue_order(
        &self,
        _chat: &str,
        _before: &StoredChatExecutionControlState,
        _after: &mut StoredChatExecutionControlState,
    ) {
    }

    fn check_queue_admission(
        &self,
        _chat: &str,
        _control: &StoredChatExecutionControlState,
        _owner: &crate::control_state::StoredQueueOwner,
    ) -> ExecutionOperationResult<()> {
        Ok(())
    }

    fn needs_dispatch_check(
        &self,
        chat: &str,
        owner: &crate::control_state::StoredQueueOwner,
    ) -> bool {
        self.queued_owner_differs(chat, owner)
    }

    fn queue_source_is_literal(&self, _chat: &str) -> ExecutionOperationResult<bool> {
        Ok(false)
    }

    fn queued_owner_differs(
        &self,
        _chat: &str,
        _owner: &garcon_contract::chat_command_contracts::AgentHandoffTarget,
    ) -> bool {
        false
    }
    fn chat_exists(&self, chat_id: &str) -> bool;
    fn unsettled_queue_receipt_keys(&self, chat_id: &str) -> HashSet<String>;
    fn publish(
        &self,
        chat_id: &str,
        control: &StoredChatExecutionControlState,
    ) -> ExecutionOperationResult<()>;
    fn input_accepted(&self, chat_id: &str) -> ExecutionOperationResult<()>;
}

#[derive(Debug, Serialize)]
pub struct ControlChangeResult {
    pub control: StoredChatExecutionControlState,
    pub changed: bool,
}

#[derive(Debug, Serialize)]
pub struct QueueEntryMutationResult {
    #[serde(flatten)]
    pub value: QueueMutationValue,
    pub control: StoredChatExecutionControlState,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueMoveResult {
    pub entry_id: String,
    pub duplicate: bool,
    pub rebased: Option<bool>,
    pub control: StoredChatExecutionControlState,
}

#[derive(Debug, Serialize)]
pub struct EnqueuedControl {
    pub entry: StoredControlInputEntry,
    pub control: StoredChatExecutionControlState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DequeuedTurnAdmission {
    Inserted,
    AlreadyCommitted,
    Discarded,
}

#[derive(Debug, Serialize)]
pub struct DequeuedTurn {
    pub input: DequeuedTurnInput,
    pub control: StoredChatExecutionControlState,
    pub inserted: bool,
}

#[derive(Debug, Serialize)]
pub struct ReservedSteer {
    pub entry: StoredQueueEntry,
    pub control: StoredChatExecutionControlState,
}

enum CommittedControl {
    Shared(Rc<Control>),
    Owned(Box<Control>),
}

impl CommittedControl {
    fn into_control(self) -> Control {
        match self {
            Self::Shared(control) => control.as_ref().clone(),
            Self::Owned(control) => *control,
        }
    }
}

impl std::ops::Deref for CommittedControl {
    type Target = Control;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Shared(control) => control.as_ref(),
            Self::Owned(control) => control.as_ref(),
        }
    }
}

struct Committed<T> {
    value: T,
    control: CommittedControl,
    changed: bool,
}

type Control = StoredChatExecutionControlState;

pub(crate) enum ControlAdmission {
    Ordinary,
    Checked(
        crate::control_state::ScriptControlCheck,
        Option<crate::control_state::ParentReply>,
    ),
    ScriptReply(crate::control_state::ScriptControlCheck),
}
type ReserveTransition = fn(
    &Control,
    &ObservedQueueEntry,
    &TransitionContext<'_>,
) -> ControlTransition<ReservedQueueSteer>;

pub struct ChatExecutionControlOperations {
    repository: Rc<dyn ChatExecutionControlRepository>,
    lock: Rc<KeyedLock>,
    host: Rc<dyn ChatExecutionControlOperationsHost>,
    project_admission: Rc<dyn ProjectAdmissionPort>,
    attachment_admission: Rc<dyn QueuedAttachmentAdmissionPort>,
    clock: Rc<dyn Clock>,
    new_id: Box<dyn Fn() -> String>,
    logger: ScopedLogger,
}

impl ChatExecutionControlOperations {
    pub fn new(
        repository: Rc<dyn ChatExecutionControlRepository>,
        lock: Rc<KeyedLock>,
        host: Rc<dyn ChatExecutionControlOperationsHost>,
        project_admission: Rc<dyn ProjectAdmissionPort>,
        attachment_admission: Rc<dyn QueuedAttachmentAdmissionPort>,
        clock: Rc<dyn Clock>,
        new_id: impl Fn() -> String + 'static,
    ) -> Self {
        Self {
            repository,
            lock,
            host,
            project_admission,
            attachment_admission,
            clock,
            new_id: Box::new(new_id),
            logger: create_logger("chat-execution-control"),
        }
    }

    async fn exclusive<T, F, Fut>(&self, chat_id: &str, work: F) -> ExecutionOperationResult<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = ExecutionOperationResult<T>>,
    {
        self.lock
            .run_exclusive(&format!("chat:{chat_id}"), work, None)
            .await?
    }

    fn transition<T>(
        &self,
        receipt_chat: Option<&str>,
        run: impl FnOnce(&TransitionContext<'_>) -> ControlTransition<T>,
    ) -> ExecutionOperationResult<ControlTransition<T>> {
        let now = to_iso_string(self.clock.now_ms())?;
        let receipts = || {
            receipt_chat.map_or_else(HashSet::new, |chat| {
                self.host.unsettled_queue_receipt_keys(chat)
            })
        };
        Ok(run(&TransitionContext {
            now: &now,
            new_id: &*self.new_id,
            unsettled_queue_receipt_keys: &receipts,
        }))
    }

    fn assert_chat_exists(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if self.host.chat_exists(chat_id) {
            Ok(())
        } else {
            Err(Box::new(DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Chat queue owner no longer exists",
                404,
                false,
            )))
        }
    }

    fn commit_now(
        &self,
        chat_id: &str,
        control: Rc<Control>,
        publish: bool,
    ) -> ExecutionOperationResult<Rc<Control>> {
        self.assert_chat_exists(chat_id)?;
        let result = self.repository.save(chat_id, control)?;
        if publish && let Err(error) = self.host.publish(chat_id, &result) {
            self.logger.warn(&format!(
                "execution-control publication failed after commit for {chat_id}: {error}"
            ));
        }
        Ok(result)
    }

    fn commit_transition<T>(
        &self,
        chat_id: &str,
        current: &Rc<Control>,
        transition: ControlTransition<T>,
    ) -> ExecutionOperationResult<Committed<T>> {
        match transition.outcome {
            TransitionOutcome::Rejected { rejection } => Err(erase_transition_error(
                transition_error(&rejection, current),
            )),
            TransitionOutcome::Ok { value } if transition.changed => self
                .commit_now(chat_id, Rc::new(transition.next), transition.public_changed)
                .map(|control| Committed {
                    value,
                    control: CommittedControl::Shared(control),
                    changed: true,
                }),
            TransitionOutcome::Ok { value } => Ok(Committed {
                value,
                control: CommittedControl::Owned(Box::new(transition.next)),
                changed: false,
            }),
        }
    }

    pub async fn read(&self, chat_id: &str) -> ExecutionOperationResult<Rc<Control>> {
        read_execution_control(&*self.repository, &self.lock, chat_id).await
    }

    pub(crate) async fn settle_literal_queue(
        &self,
        chat: &str,
        previous: &crate::selection_snapshot::SelectionDestination,
        settled: &str,
        epoch: &str,
        is_current: &dyn Fn() -> bool,
    ) -> ExecutionOperationResult<()> {
        self.exclusive(chat, || async {
            if is_current() {
                let mut control = self.repository.load(chat);
                if !control.entries.is_empty() {
                    crate::queued_handoffs::settle_literal_queue(
                        Rc::make_mut(&mut control),
                        previous,
                        settled,
                        epoch,
                    );
                    self.commit_now(chat, control, false)?;
                }
            }
            Ok(())
        })
        .await
    }

    pub async fn with_control<T, F, Fut>(
        &self,
        chat_id: &str,
        operation: F,
    ) -> ExecutionOperationResult<T>
    where
        F: FnOnce(Control) -> Fut,
        Fut: Future<Output = ExecutionOperationResult<T>>,
    {
        self.exclusive(chat_id, || {
            let current = self.repository.load(chat_id);
            operation(current.as_ref().clone())
        })
        .await
    }

    pub async fn create(
        &self,
        chat_id: &str,
        input: &QueueEntryInput,
        admission_deadline: Option<f64>,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let transition = self.transition(Some(chat_id), |context| {
                create_queue_entry(&current, input, context)
            })?;
            if matches!(&transition.outcome, TransitionOutcome::Ok { value } if !value.duplicate) {
                self.assert_queue_destination(chat_id, input, &current)?;
                self.assert_supported_queue_order(chat_id, &current, &transition.next)?;
                let needs_handoff = input
                    .owner
                    .as_ref()
                    .is_some_and(|plan| self.host.queued_owner_differs(chat_id, &plan.entry));
                if !needs_handoff {
                    self.project_admission
                        .assert_available(chat_id, admission_deadline)
                        .await?;
                    if !input.images.is_empty() {
                        self.attachment_admission
                            .assert_supported(chat_id, &input.images)?;
                    }
                }
                if let Some(plan) = &input.owner {
                    self.host
                        .check_queue_admission(chat_id, &current, &plan.entry)?;
                }
            }
            let Committed { value, control, .. } =
                self.commit_transition(chat_id, &current, transition)?;
            if !value.duplicate {
                self.host.input_accepted(chat_id)?;
                self.log_mutation(
                    "create",
                    chat_id,
                    &value.entry_id,
                    &control,
                    value.entry.as_ref().map(|entry| entry.0.revision),
                    None,
                );
            }
            Ok(QueueEntryMutationResult {
                value,
                control: control.into_control(),
            })
        })
        .await
    }

    pub async fn create_steer(
        &self,
        chat_id: &str,
        content: &str,
        command: &QueueCommandIdentity,
        submission: &StoredQueueSubmissionIdentity,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let owner = if current.entries.iter().any(|entry| entry.owner.is_some()) {
                self.host
                    .current_queue_owner(chat_id)
                    .map(|entry| QueueOwnerPlan {
                        entry: entry.into(),
                        pin_inherited: None,
                    })
            } else {
                None
            };
            let input = QueuedSteerInput {
                owner,
                content: content.to_owned(),
                command: Some(command.clone()),
                submission: Some(submission.clone()),
            };
            let transition = self.transition(Some(chat_id), |context| {
                create_queued_steer(&current, &input, context)
            })?;
            let Committed { value, control, .. } =
                self.commit_transition(chat_id, &current, transition)?;
            if !value.duplicate {
                self.host.input_accepted(chat_id)?;
                self.log_mutation(
                    "create-steer",
                    chat_id,
                    &value.entry_id,
                    &control,
                    None,
                    None,
                );
            }
            Ok(QueueCommandMutationResult {
                entry_id: value.entry_id,
                control: control.into_control(),
                duplicate: value.duplicate,
            })
        })
        .await
    }

    pub async fn mark_steer(
        &self,
        chat_id: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<Control> {
        self.exclusive(chat_id, || async {
            let current = self.load_for_steering(chat_id, input)?;
            let transition = self.transition(None, |context| {
                mark_queue_entry_steer(&current, input, context)
            })?;
            let committed = self.commit_transition(chat_id, &current, transition)?;
            if committed.changed {
                self.log_mutation(
                    "mark-steer",
                    chat_id,
                    &input.entry_id,
                    &committed.control,
                    None,
                    None,
                );
            }
            Ok(committed.control.into_control())
        })
        .await
    }

    pub async fn replace(
        &self,
        chat_id: &str,
        input: &ReplaceQueueEntryInput,
    ) -> ExecutionOperationResult<QueueEntryMutationResult> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let transition = self.transition(Some(chat_id), |context| {
                replace_queue_entry(&current, input, context)
            })?;
            if let TransitionOutcome::Rejected { rejection } = &transition.outcome {
                let error = transition_error(rejection, &current);
                self.log_mutation(
                    "replace",
                    chat_id,
                    &input.entry_id,
                    &current,
                    revision(&current, &input.entry_id),
                    Some(error.domain_error().code),
                );
            }
            let Committed { value, control, .. } =
                self.commit_transition(chat_id, &current, transition)?;
            if !value.duplicate {
                self.host.input_accepted(chat_id)?;
                self.log_mutation(
                    "replace",
                    chat_id,
                    &input.entry_id,
                    &control,
                    value.entry.as_ref().map(|entry| entry.0.revision),
                    None,
                );
            }
            Ok(QueueEntryMutationResult {
                value,
                control: control.into_control(),
            })
        })
        .await
    }

    pub async fn delete(
        &self,
        chat_id: &str,
        input: &DeleteQueueEntryInput,
    ) -> ExecutionOperationResult<QueueCommandMutationResult> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let mut transition = self.transition(Some(chat_id), |context| {
                delete_queue_entry(&current, input, context)
            })?;
            if matches!(&transition.outcome, TransitionOutcome::Ok { value } if !value.duplicate) {
                self.host
                    .reconcile_queue_order(chat_id, &current, &mut transition.next);
            }
            if let TransitionOutcome::Rejected { rejection } = &transition.outcome {
                let error = transition_error(rejection, &current);
                self.log_mutation(
                    "delete",
                    chat_id,
                    &input.entry_id,
                    &current,
                    revision(&current, &input.entry_id),
                    Some(error.domain_error().code),
                );
            }
            let Committed { value, control, .. } =
                self.commit_transition(chat_id, &current, transition)?;
            if !value.duplicate {
                self.log_mutation("delete", chat_id, &input.entry_id, &control, None, None);
            }
            Ok(QueueCommandMutationResult {
                entry_id: value.entry_id,
                control: control.into_control(),
                duplicate: value.duplicate,
            })
        })
        .await
    }

    pub async fn move_entry(
        &self,
        chat_id: &str,
        input: &MoveQueueEntryInput,
    ) -> ExecutionOperationResult<QueueMoveResult> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let mut transition = self.transition(Some(chat_id), |context| {
                move_queue_entry(&current, input, context)
            })?;
            if matches!(&transition.outcome, TransitionOutcome::Ok { value } if !value.value.duplicate) {
                self.assert_supported_queue_order(chat_id, &current, &transition.next)?;
                self.host.reconcile_queue_order(chat_id, &current, &mut transition.next);
            }
            if let TransitionOutcome::Rejected { rejection } = &transition.outcome {
                let error = transition_error(rejection, &current);
                self.log_move(
                    chat_id,
                    input,
                    &current,
                    None,
                    Some(error.domain_error().code),
                );
            }
            let Committed { value, control, .. } =
                self.commit_transition(chat_id, &current, transition)?;
            if !value.value.duplicate {
                self.log_move(chat_id, input, &control, value.rebased, None);
            }
            Ok(QueueMoveResult {
                entry_id: value.value.entry_id,
                duplicate: value.value.duplicate,
                rebased: value.rebased,
                control: control.into_control(),
            })
        })
        .await
    }

    fn assert_queue_destination(
        &self,
        chat_id: &str,
        input: &QueueEntryInput,
        current: &Control,
    ) -> ExecutionOperationResult<()> {
        let Some(expected) = input
            .submission
            .as_ref()
            .and_then(|submission| submission.expected_queue_destination.as_ref())
        else {
            return Ok(());
        };
        let durable = self.host.current_queue_owner(chat_id).ok_or_else(|| {
            crate::command_support::validation(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
            )
        })?;
        assert_queue_destination(expected, current, &durable).map_err(|error| {
            QueueEntryMutationError::new(
                QueueEntryMutationCode::StaleDestination,
                error.to_string(),
                current,
            )
            .into()
        })
    }

    fn assert_supported_queue_order(
        &self,
        chat_id: &str,
        current: &Control,
        proposed: &Control,
    ) -> ExecutionOperationResult<()> {
        if let Some(source) = self.host.current_queue_owner(chat_id)
            && returns_to_source(proposed, &source)
            && self.host.queue_source_is_literal(chat_id)?
        {
            return Err(QueueEntryMutationError::new(
                QueueEntryMutationCode::UnsupportedOrder,
                "Queued messages for a literal execution agent must run before switching away from it.",
                current,
            ).into());
        }
        Ok(())
    }

    pub async fn clear(&self, chat_id: &str) -> ExecutionOperationResult<Control> {
        self.change_pending(chat_id, clear_queue, &|| Ok(())).await
    }

    pub async fn discard_pending_input(&self, chat_id: &str) -> ExecutionOperationResult<Control> {
        self.discard_pending_input_checked(chat_id, &|| Ok(()))
            .await
    }

    pub(crate) async fn discard_pending_input_checked(
        &self,
        chat_id: &str,
        check_binding: &dyn Fn() -> ExecutionOperationResult<()>,
    ) -> ExecutionOperationResult<Control> {
        self.change_pending(chat_id, discard_pending_input, check_binding)
            .await
    }

    async fn change_pending(
        &self,
        chat_id: &str,
        change: fn(&Control, &TransitionContext<'_>) -> ControlTransition<()>,
        check_binding: &dyn Fn() -> ExecutionOperationResult<()>,
    ) -> ExecutionOperationResult<Control> {
        self.exclusive(chat_id, || async {
            check_binding()?;
            let current = self.repository.load(chat_id);
            let transition = self.transition(None, |context| change(&current, context))?;
            self.commit_transition(chat_id, &current, transition)
                .map(|committed| committed.control.into_control())
        })
        .await
    }

    pub async fn enqueue_control(
        &self,
        chat_id: &str,
        input: &StoredControlInput,
    ) -> ExecutionOperationResult<EnqueuedControl> {
        self.enqueue_control_guarded(chat_id, input, ControlAdmission::Ordinary)
            .await
    }

    pub(crate) async fn enqueue_control_guarded(
        &self,
        chat_id: &str,
        input: &StoredControlInput,
        admission: ControlAdmission,
    ) -> ExecutionOperationResult<EnqueuedControl> {
        self.exclusive(chat_id, || async {
            self.assert_chat_exists(chat_id)?;
            if let ControlAdmission::Checked(guard, _) | ControlAdmission::ScriptReply(guard) =
                &admission
            {
                guard.check()?;
            }
            let current = self.repository.load(chat_id);
            let mut transition = self.transition(None, |context| {
                enqueue_control_input(&current, input, context)
            })?;
            if let TransitionOutcome::Ok { .. } = &transition.outcome
                && let Some(entry) = transition.next.control_entries.last_mut()
            {
                match admission {
                    ControlAdmission::ScriptReply(guard) => entry.script_guard = Some(guard),
                    ControlAdmission::Checked(_, presentation) => entry.parent_reply = presentation,
                    ControlAdmission::Ordinary => {}
                }
            }
            let Committed { value, control, .. } =
                self.commit_transition(chat_id, &current, transition)?;
            self.log_control_mutation("enqueue", chat_id, &value, &control);
            self.host.input_accepted(chat_id)?;
            Ok(EnqueuedControl {
                entry: value,
                control: control.into_control(),
            })
        })
        .await
    }

    pub async fn pause(&self, chat_id: &str) -> ExecutionOperationResult<ControlChangeResult> {
        self.pause_if(chat_id, |_| true).await
    }

    pub async fn pause_for_unavailable_project(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<ControlChangeResult> {
        self.pause_if(chat_id, |current| {
            !current.entries.is_empty()
                && next_queued_turn(current)
                    .is_none_or(|entry| self.owner_matches_chat(chat_id, entry))
                && current
                    .entries
                    .iter()
                    .all(|entry| entry.status == StoredQueueEntryStatus::Queued)
        })
        .await
    }

    pub(crate) async fn pause_if(
        &self,
        chat_id: &str,
        eligible: impl FnOnce(&Control) -> bool,
    ) -> ExecutionOperationResult<ControlChangeResult> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            if !eligible(&current) {
                return Ok(ControlChangeResult {
                    control: current.as_ref().clone(),
                    changed: false,
                });
            }
            let transition = self.transition(None, |context| pause_queue(&current, context))?;
            let committed = self.commit_transition(chat_id, &current, transition)?;
            if committed.changed {
                self.log_pause_mutation("pause", chat_id, &committed.control, None);
            }
            Ok(ControlChangeResult {
                control: committed.control.into_control(),
                changed: committed.changed,
            })
        })
        .await
    }

    pub async fn resume(
        &self,
        chat_id: &str,
        pause_id: &str,
    ) -> ExecutionOperationResult<ControlChangeResult> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let transition =
                self.transition(None, |context| resume_queue(&current, pause_id, context))?;
            let committed = self.commit_transition(chat_id, &current, transition)?;
            if committed.changed {
                self.log_pause_mutation("resume", chat_id, &committed.control, None);
            }
            Ok(ControlChangeResult {
                control: committed.control.into_control(),
                changed: committed.changed,
            })
        })
        .await
    }

    pub async fn dequeue_next_turn(
        &self,
        chat_id: &str,
        admit: impl FnOnce(&DequeuedTurnInput) -> ExecutionOperationResult<DequeuedTurnAdmission>,
    ) -> ExecutionOperationResult<Option<DequeuedTurn>> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let mut transition =
                self.transition(None, |context| dequeue_next_turn(&current, context))?;
            let input = match transition.outcome {
                TransitionOutcome::Rejected { rejection } => {
                    return Err(erase_transition_error(transition_error(
                        &rejection, &current,
                    )));
                }
                TransitionOutcome::Ok { value: None } => return Ok(None),
                TransitionOutcome::Ok { value: Some(input) } => input,
            };
            let admission = admit(&input)?;
            if admission == DequeuedTurnAdmission::Discarded {
                transition.next.recently_dispatched = current.recently_dispatched.clone();
            }
            let control =
                self.commit_now(chat_id, Rc::new(transition.next), transition.public_changed)?;
            match &input {
                DequeuedTurnInput::Control { entry } => {
                    self.log_control_mutation("dequeue", chat_id, entry, &control)
                }
                DequeuedTurnInput::User { entry } => self.log_mutation(
                    "pop",
                    chat_id,
                    &entry.id,
                    &control,
                    Some(entry.revision),
                    None,
                ),
            }
            Ok(Some(DequeuedTurn {
                input,
                control: control.as_ref().clone(),
                inserted: admission == DequeuedTurnAdmission::Inserted,
            }))
        })
        .await
    }

    pub async fn reserve_steer(
        &self,
        chat_id: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<ReservedSteer> {
        self.reserve(chat_id, input, reserve_queue_steer).await
    }

    pub async fn reserve_pending_steer(
        &self,
        chat_id: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<ReservedSteer> {
        self.reserve(chat_id, input, reserve_pending_steer).await
    }

    pub(crate) fn owner_matches_chat(&self, chat_id: &str, entry: &StoredQueueEntry) -> bool {
        !entry
            .owner
            .as_ref()
            .is_some_and(|owner| self.host.needs_dispatch_check(chat_id, owner))
    }

    fn load_for_steering(
        &self,
        chat_id: &str,
        input: &ObservedQueueEntry,
    ) -> ExecutionOperationResult<Rc<Control>> {
        self.assert_chat_exists(chat_id)?;
        let current = self.repository.load(chat_id);
        if current
            .entries
            .iter()
            .any(|entry| entry.id == input.entry_id && !self.owner_matches_chat(chat_id, entry))
        {
            return Err(DomainError::new(
                ErrorCode::OPERATION_UNSUPPORTED,
                "This entry is queued for another chat owner.",
                409,
                false,
            )
            .into());
        }
        Ok(current)
    }

    async fn reserve(
        &self,
        chat_id: &str,
        input: &ObservedQueueEntry,
        reserve: ReserveTransition,
    ) -> ExecutionOperationResult<ReservedSteer> {
        self.exclusive(chat_id, || async {
            let current = self.load_for_steering(chat_id, input)?;
            let transition = self.transition(None, |context| reserve(&current, input, context))?;
            let control = self
                .commit_transition(chat_id, &current, transition)?
                .control;
            let entry = control
                .entries
                .iter()
                .find(|entry| entry.id == input.entry_id)
                .expect("reservation retains the entry")
                .clone();
            self.log_mutation(
                "steer-reserve",
                chat_id,
                &entry.id,
                &control,
                Some(entry.revision),
                None,
            );
            Ok(ReservedSteer {
                entry,
                control: control.into_control(),
            })
        })
        .await
    }

    pub async fn release_steer(
        &self,
        chat_id: &str,
        entry_id: &str,
    ) -> ExecutionOperationResult<Control> {
        self.settle_steer(chat_id, entry_id, release_queue_steer, "steer-release")
            .await
    }

    pub async fn consume_steer(
        &self,
        chat_id: &str,
        entry_id: &str,
        outcome: Option<PendingSteerOutcome>,
    ) -> ExecutionOperationResult<Control> {
        self.settle_steer(
            chat_id,
            entry_id,
            |current, entry, context| consume_queue_steer(current, entry, outcome, context),
            "steer-consume",
        )
        .await
    }

    async fn settle_steer(
        &self,
        chat_id: &str,
        entry_id: &str,
        settle: impl FnOnce(&Control, &str, &TransitionContext<'_>) -> ControlTransition<()>,
        operation: &str,
    ) -> ExecutionOperationResult<Control> {
        self.exclusive(chat_id, || async {
            self.assert_chat_exists(chat_id)?;
            let current = self.repository.load(chat_id);
            let transition =
                self.transition(None, |context| settle(&current, entry_id, context))?;
            let committed = self.commit_transition(chat_id, &current, transition)?;
            if committed.changed {
                self.log_mutation(operation, chat_id, entry_id, &committed.control, None, None);
            }
            Ok(committed.control.into_control())
        })
        .await
    }

    pub async fn requeue_and_pause(
        &self,
        chat_id: &str,
        entry_id: &str,
        kind: AutomaticQueuePauseKind,
    ) -> ExecutionOperationResult<Control> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            let prior_revision = revision(&current, entry_id);
            let transition = self.transition(None, |context| {
                requeue_and_pause(
                    &current,
                    &RequeueAndPauseInput {
                        entry_id: entry_id.to_owned(),
                        kind,
                    },
                    context,
                )
            })?;
            let control = self
                .commit_transition(chat_id, &current, transition)?
                .control;
            if prior_revision.is_some() {
                self.log_mutation("requeue", chat_id, entry_id, &control, prior_revision, None);
            }
            self.log_pause_mutation("pause", chat_id, &control, Some(entry_id));
            Ok(control.into_control())
        })
        .await
    }

    pub async fn pause_after_failure(
        &self,
        chat_id: &str,
        cause: &FailurePauseCause,
    ) -> ExecutionOperationResult<()> {
        self.pause_after_failure_if(chat_id, cause, |_| true)
            .await?;
        Ok(())
    }

    pub(crate) async fn pause_after_handoff_failure(
        &self,
        chat_id: &str,
        entry_id: &str,
        still_running: impl FnOnce() -> bool,
    ) -> ExecutionOperationResult<bool> {
        self.pause_after_failure_if(
            chat_id,
            &FailurePauseCause::QueuedTurnFailed {
                entry_id: entry_id.to_owned(),
            },
            |control| {
                still_running()
                    && next_queued_turn(control).is_some_and(|entry| entry.id == entry_id)
            },
        )
        .await
    }

    async fn pause_after_failure_if(
        &self,
        chat_id: &str,
        cause: &FailurePauseCause,
        eligible: impl FnOnce(&Control) -> bool,
    ) -> ExecutionOperationResult<bool> {
        self.exclusive(chat_id, || async {
            let current = self.repository.load(chat_id);
            if !has_pending_turn_input(&current) || !eligible(&current) {
                return Ok(false);
            }
            let transition = self.transition(None, |context| {
                pause_after_failure(&current, cause, context)
            })?;
            let committed = self.commit_transition(chat_id, &current, transition)?;
            if committed.changed {
                let entry_id = match cause {
                    FailurePauseCause::QueuedTurnFailed { entry_id } => Some(entry_id.as_str()),
                    FailurePauseCause::TurnFailed { .. } => None,
                };
                self.log_pause_mutation("pause", chat_id, &committed.control, entry_id);
            }
            Ok(committed.changed)
        })
        .await
    }

    pub fn delete_stored(&self, chat_id: &str) {
        self.repository.delete(chat_id);
    }

    fn log_mutation(
        &self,
        operation: &str,
        chat_id: &str,
        entry_id: &str,
        control: &Control,
        revision: Option<u64>,
        error_code: Option<ErrorCode>,
    ) {
        self.logger.debug(&format!(
            "queue mutation chatId={chat_id} operation={operation} entryId={entry_id} revision={revision:?} queueVersion={} queuedCount={} errorCode={error_code:?}",
            control.version, control.entries.len(),
        ));
    }

    fn log_move(
        &self,
        chat_id: &str,
        input: &MoveQueueEntryInput,
        control: &Control,
        rebased: Option<bool>,
        error_code: Option<ErrorCode>,
    ) {
        self.logger.debug(&format!(
            "queue mutation chatId={chat_id} operation=move entryId={} targetEntryId={} placement={:?} expectedReorderRevision={} reorderRevision={} queueVersion={} queuedCount={} rebased={rebased:?} errorCode={error_code:?}",
            input.entry_id, input.target_entry_id, input.placement, input.expected_reorder_revision, control.reorder_revision, control.version, control.entries.len(),
        ));
    }

    fn log_pause_mutation(
        &self,
        operation: &str,
        chat_id: &str,
        control: &Control,
        entry_id: Option<&str>,
    ) {
        self.logger.debug(&format!(
            "queue pause mutation chatId={chat_id} operation={operation} entryId={entry_id:?} pauseId={:?} pauseKind={:?} queueVersion={} queuedCount={}",
            control.pause.as_ref().map(|pause| &pause.id), control.pause.as_ref().map(|pause| &pause.kind), control.version, control.entries.len(),
        ));
    }

    fn log_control_mutation(
        &self,
        operation: &str,
        chat_id: &str,
        entry: &StoredControlInputEntry,
        control: &Control,
    ) {
        self.logger.debug(&format!(
            "control input lane mutation chatId={chat_id} operation={operation} entryId={} laneDepth={}",
            entry.id, control.control_entries.len(),
        ));
    }
}

pub(crate) async fn read_execution_control(
    repository: &dyn ChatExecutionControlRepository,
    lock: &KeyedLock,
    chat_id: &str,
) -> ExecutionOperationResult<Rc<Control>> {
    Ok(lock
        .run_exclusive(
            &format!("chat:{chat_id}"),
            || async { repository.load(chat_id) },
            None,
        )
        .await?)
}

fn revision(control: &Control, entry_id: &str) -> Option<u64> {
    control
        .entries
        .iter()
        .find(|entry| entry.id == entry_id)
        .map(|entry| entry.revision)
}
