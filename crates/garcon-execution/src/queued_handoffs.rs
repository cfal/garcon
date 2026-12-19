use std::{cell::RefCell, collections::HashMap, rc::Rc};

use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_chats::{
    agent_ownership_journal_format::ResolvedAgentHandoffTarget,
    registry_contracts::ChatRegistryEntry,
};
use garcon_contract::{
    chat_command_contracts::{
        AgentHandoffRequest, AgentHandoffTarget, QueueDestination, QueueEntryCreateCommandRequest,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    executors::{LOCAL_EXECUTOR_ID, effective_executor_id},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::{
    domain_error::as_domain_error,
    errors::{AgentDeliveryOutcome, executor_disconnect::as_agent_call_error},
};
use garcon_js::OptionalNullable;
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};

use crate::{
    agent_handoff_service::AgentHandoffService,
    agent_handoff_target::{HandoffKind, ResolveHandoffTarget},
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    catalog_service::AgentCatalogService,
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_support::{CommandSupport, validation},
    control_state::{
        QueueOwnerPlan, StoredChatExecutionControlState, StoredQueueEntry, next_queued_turn,
    },
    handoff_commands::{
        PromptlessHandoff, QueuedHandoffSuperseded, SelectionRequest, commit_promptless_handoff,
    },
    types::{ChatExecutionCommands, ExecutionOperationResult},
};

#[derive(PartialEq)]
enum WaitingOn {
    Executor { executor: String, entry_id: String },
    Recovery,
}

pub(crate) enum QueueOwnerSource {
    Tail,
    Chat,
}

pub struct QueuedHandoffs {
    support: CommandSupport,
    handoffs: Rc<AgentHandoffService>,
    manager: Rc<ExecutorManager>,
    directory: Rc<AgentDirectory>,
    capabilities: CatalogCapabilities,
    waiting: RefCell<HashMap<String, WaitingOn>>,
    logger: ScopedLogger,
}

impl QueuedHandoffs {
    pub fn new(
        support: CommandSupport,
        handoffs: Rc<AgentHandoffService>,
        manager: Rc<ExecutorManager>,
        directory: Rc<AgentDirectory>,
        catalog: Rc<AgentCatalogService>,
    ) -> Self {
        Self {
            support,
            handoffs,
            manager,
            capabilities: CatalogCapabilities::new(directory.clone(), catalog),
            directory,
            waiting: RefCell::default(),
            logger: create_logger("queued-handoff"),
        }
    }

    pub(crate) fn has_pending(&self, chat: &str) -> bool {
        self.handoffs.has_pending(chat)
    }

    pub(crate) fn owner_differs(&self, chat: &str, owner: &AgentHandoffTarget) -> bool {
        self.support
            .chats
            .get_chat(chat)
            .is_some_and(|chat| owner_differs_from_chat(owner, &chat))
    }

    pub(crate) fn current_owner(&self, chat: &str) -> Option<AgentHandoffTarget> {
        self.support
            .chats
            .get_chat(chat)
            .as_ref()
            .map(current_owner)
    }

    pub(crate) async fn plan_enqueue(
        &self,
        input: &QueueEntryCreateCommandRequest,
        control: &StoredChatExecutionControlState,
        source: QueueOwnerSource,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<QueueOwnerPlan>> {
        let chat =
            self.support.chats.get_chat(&input.chat_id).ok_or_else(|| {
                validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
            })?;
        if let Some((entry, _)) =
            control.queued_submission(&input.transcript_view_id, &input.client_message_id)
        {
            return Ok(entry.owner.as_deref().cloned().map(|entry| QueueOwnerPlan {
                entry,
                pin_inherited: None,
            }));
        }
        let preceding = queued_tail_entry(control).and_then(|entry| entry.owner.as_deref());
        let durable = current_owner(&chat);
        if let Some(expected) = &input.expected_queue_destination {
            assert_queue_destination(expected, control, &durable)?;
        }
        let owner = match &input.handoff {
            None => {
                let Some(queued) = preceding else {
                    return Ok(None);
                };
                inherited_owner(source, queued, &chat)?
            }
            Some(handoff) => {
                self.resolve_owner(handoff, &chat, preceding.unwrap_or(&durable), deadline)
                    .await?
            }
        };
        if owner_differs_from_chat(&owner, &chat)
            && (input.handoff.is_some()
                || self
                    .manager
                    .is_ready(&effective_executor_id(owner.executor_id.as_deref())))
        {
            assert_attachments_supported(
                &self.capabilities,
                AttachmentSupportInput {
                    agent_id: &owner.agent_id,
                    executor_id: owner.executor_id.as_deref(),
                    model: Some(&owner.model),
                    api_provider_id: owner.api_provider_id.as_deref(),
                    model_endpoint_id: owner.model_endpoint_id.as_deref(),
                    attachments: input.images.as_deref().unwrap_or_default(),
                },
            )?;
        }
        Ok(Some(QueueOwnerPlan {
            entry: owner,
            pin_inherited: input.handoff.as_ref().map(|_| {
                let mut pin = durable;
                if self
                    .directory
                    .get(&chat.agent_id, chat.executor_id.as_deref())
                    .is_some_and(|integration| integration.literal_execution.is_some())
                {
                    pin.project_path = None;
                }
                pin
            }),
        }))
    }

    async fn resolve_owner(
        &self,
        request: &AgentHandoffRequest,
        chat: &ChatRegistryEntry,
        followed: &AgentHandoffTarget,
        deadline: f64,
    ) -> ExecutionOperationResult<AgentHandoffTarget> {
        if request.expected_agent_ownership_epoch != chat.agent_ownership_epoch {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Chat ownership changed before the message was queued.",
                409,
            )
            .into());
        }
        let mut request = request.clone();
        let executor = effective_executor_id(
            request
                .target
                .executor_id
                .as_deref()
                .or(followed.executor_id.as_deref()),
        );
        if request.target.project_path.is_none() {
            if followed.executor_id.as_deref() != Some(executor.as_str()) {
                return Err(validation(
                    ErrorCode::VALIDATION_FAILED,
                    "A queued handoff to another executor must name its folder.",
                    400,
                )
                .into());
            }
            request.target.project_path = followed.project_path.clone();
        }
        request.target.executor_id = Some(executor);
        let signal = self.handoffs.shutdown_signal();
        let target = self
            .handoffs
            .resolve_selection(
                ResolveHandoffTarget {
                    chat,
                    handoff: &request,
                    require_explicit_bypass: false,
                    deadline,
                    signal: Some(&signal),
                },
                HandoffKind::QueueSelection,
            )
            .await?;
        Ok(pinned_target(target))
    }

    pub(crate) async fn commit(
        self: &Rc<Self>,
        coordinator: Rc<ChatExecutionCoordinator>,
        chat: ChatId,
        entry_id: String,
    ) -> ExecutionOperationResult<bool> {
        let this = self.clone();
        self.support
            .with_chat_mutation_lock(chat.clone(), move |deadline| async move {
                if coordinator.shutting_down() || this.awaiting_recovery(&chat) {
                    return Ok(false);
                }
                this.forget(&chat);
                let Some(source) = this.support.chats.get_chat(&chat) else {
                    return Ok(false);
                };
                if this.has_pending(&chat) {
                    this.wait_for_recovery(&chat);
                    return Ok(false);
                }
                let Some(control) = coordinator.read_queued_handoff_control(&chat).await? else {
                    return Ok(false);
                };
                let Some(entry) = next_queued_turn(&control).filter(|entry| entry.id == entry_id)
                else {
                    return Ok(true);
                };
                let Some(target) = entry
                    .owner
                    .as_deref()
                    .filter(|owner| owner_differs_from_chat(owner, &source))
                else {
                    return Ok(true);
                };
                if coordinator.owns_execution(&chat) {
                    return Ok(true);
                }
                let reservation = coordinator.reserve_transcript_snapshot(&chat)?;
                let result = this
                    .commit_reserved(&coordinator, &chat, &source, entry, target, deadline)
                    .await;
                let proceed = match result {
                    Ok(ready) => Ok(ready),
                    Err(_) if coordinator.shutting_down() => Ok(false),
                    Err(error) if error.is::<QueuedHandoffSuperseded>() => Ok(true),
                    Err(error)
                        if this.wait_after_failure(&chat, &entry.id, target, error.as_ref()) =>
                    {
                        Ok(false)
                    }
                    Err(error) => coordinator
                        .fail_queued_handoff(&chat, entry, error.as_ref())
                        .await
                        .map(|paused| !paused),
                };
                coordinator
                    .release_transcript_snapshot(&reservation)
                    .await?;
                proceed
            })
            .await
    }

    async fn commit_reserved(
        &self,
        coordinator: &Rc<ChatExecutionCoordinator>,
        chat: &ChatId,
        source: &ChatRegistryEntry,
        entry: &StoredQueueEntry,
        target: &AgentHandoffTarget,
        deadline: f64,
    ) -> ExecutionOperationResult<bool> {
        if coordinator
            .retire_committed_handoff_input(chat, entry)
            .await?
        {
            return Ok(true);
        }
        if coordinator.shutting_down() {
            return Ok(false);
        }
        if !destination_differs_from_chat(target, source) {
            return Err(validation(
                ErrorCode::INCOMPLETE_EXECUTION_CONFIG,
                "The queued message's pinned model or permissions differ from the current settings. Restore its settings or remove the queued message.",
                409,
            ).into());
        }
        if self.wait_for_executor(chat, &entry.id, target) {
            return Ok(false);
        }
        commit_promptless_handoff(PromptlessHandoff {
            support: &self.support,
            coordinator,
            service: &self.handoffs,
            chat_id: chat.clone(),
            client_request_id: uuid::Uuid::new_v4().to_string(),
            request: SelectionRequest::Switch(Box::new(AgentHandoffRequest {
                target: target.clone(),
                expected_agent_ownership_epoch: source.agent_ownership_epoch.clone(),
            })),
            signal: self.handoffs.shutdown_signal(),
            deadline,
            queue_entry: Some(entry.id.clone()),
        })
        .await?;
        Ok(true)
    }

    fn wait_after_failure(
        &self,
        chat: &str,
        entry: &str,
        target: &AgentHandoffTarget,
        error: &(dyn std::error::Error + 'static),
    ) -> bool {
        let domain = as_domain_error(error);
        if domain.is_some_and(|error| error.code == ErrorCode::OWNERSHIP_TRANSFER_PENDING) {
            self.wait_for_recovery(chat);
            return true;
        }
        let retryable = domain.is_some_and(|error| error.retryable)
            || as_agent_call_error(error)
                .is_some_and(|call| call.outcome != AgentDeliveryOutcome::Rejected);
        retryable && self.wait_for_executor(chat, entry, target)
    }

    fn wait_for_recovery(&self, chat: &str) {
        self.waiting
            .borrow_mut()
            .insert(chat.to_owned(), WaitingOn::Recovery);
    }

    fn wait_for_executor(&self, chat: &str, entry: &str, target: &AgentHandoffTarget) -> bool {
        let executor = target.executor_id.as_deref().unwrap_or(LOCAL_EXECUTOR_ID);
        if self.manager.is_ready(executor)
            || !self
                .manager
                .list()
                .iter()
                .any(|item| item.id == executor && item.enabled)
        {
            return false;
        }
        self.waiting.borrow_mut().insert(
            chat.to_owned(),
            WaitingOn::Executor {
                executor: executor.to_owned(),
                entry_id: entry.to_owned(),
            },
        );
        self.logger.debug(&format!(
            "Waiting for executor {executor} before dispatching {chat}/{entry}"
        ));
        true
    }

    pub(crate) fn forget(&self, chat: &str) {
        self.waiting.borrow_mut().remove(chat);
    }

    pub(crate) fn retire_superseded_wait(
        &self,
        chat: &str,
        control: &StoredChatExecutionControlState,
    ) {
        let mut waiting = self.waiting.borrow_mut();
        if let Some(WaitingOn::Executor { entry_id, .. }) = waiting.get(chat)
            && next_queued_turn(control).is_none_or(|entry| &entry.id != entry_id)
        {
            waiting.remove(chat);
        }
    }

    pub(crate) fn awaiting_recovery(&self, chat: &str) -> bool {
        matches!(self.waiting.borrow().get(chat), Some(WaitingOn::Recovery))
    }

    pub(crate) fn take_executor_ready(&self, executor: &str) -> Vec<String> {
        self.take_executor_waits(|target| target == executor)
    }

    pub(crate) fn take_retired_executor_waits(&self) -> Vec<String> {
        if self.waiting.borrow().is_empty() {
            return Vec::new();
        }
        let enabled: std::collections::HashSet<_> = self
            .manager
            .list()
            .into_iter()
            .filter(|item| item.enabled)
            .map(|item| item.id)
            .collect();
        self.take_executor_waits(|target| !enabled.contains(target))
    }

    fn take_executor_waits(&self, matches_executor: impl Fn(&str) -> bool) -> Vec<String> {
        let mut ready = Vec::new();
        self.waiting.borrow_mut().retain(|chat, waiting| {
            if matches!(waiting, WaitingOn::Executor { executor: target, .. } if matches_executor(target))
            {
                ready.push(chat.clone());
                false
            } else {
                true
            }
        });
        ready
    }

    pub(crate) fn take_recovered(&self, chat: &str) -> bool {
        let mut waiting = self.waiting.borrow_mut();
        if waiting.get(chat) == Some(&WaitingOn::Recovery) {
            waiting.remove(chat);
            true
        } else {
            false
        }
    }
}

pub(crate) fn assert_pinned_target(
    pinned: &AgentHandoffTarget,
    resolved: &ResolvedAgentHandoffTarget,
) -> ExecutionOperationResult<()> {
    if resolved.project_path != pinned.project_path {
        return Err(validation(
            ErrorCode::PROJECT_UNAVAILABLE,
            "The queued handoff folder resolves to a different location. Remove the queued message and choose its folder again.",
            409,
        ).into());
    }
    if pinned_settings_differ(pinned, &pinned_target(resolved.clone())) {
        return Err(validation(
            ErrorCode::INCOMPLETE_EXECUTION_CONFIG,
            "The queued handoff's pinned execution settings no longer resolve. Remove the queued message and choose its settings again.",
            409,
        ).into());
    }
    Ok(())
}

fn pinned_target(target: ResolvedAgentHandoffTarget) -> AgentHandoffTarget {
    AgentHandoffTarget {
        executor_id: target.executor_id.as_option().cloned(),
        project_path: target.project_path,
        agent_id: target.agent_id,
        model: target.model,
        api_provider_id: target
            .api_provider_id
            .map(NonEmptyTrimmedString::into_string)
            .into(),
        model_endpoint_id: target
            .model_endpoint_id
            .map(NonEmptyTrimmedString::into_string)
            .into(),
        model_protocol: target.model_protocol.into(),
        permission_mode: Some(target.permission_mode),
        thinking_mode: Some(target.thinking_mode),
        agent_settings: Some(target.agent_settings),
    }
}

fn inherited_owner(
    source: QueueOwnerSource,
    queued: &AgentHandoffTarget,
    chat: &ChatRegistryEntry,
) -> ExecutionOperationResult<AgentHandoffTarget> {
    if matches!(source, QueueOwnerSource::Chat) && owner_differs_from_chat(queued, chat) {
        return Err(validation(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "Scheduled input was not queued because the queue targets a different owner or execution settings.",
            409,
        ).into());
    }
    Ok(queued.clone())
}

fn queued_tail_entry(control: &StoredChatExecutionControlState) -> Option<&StoredQueueEntry> {
    control
        .entries
        .iter()
        .rev()
        .find(|entry| entry.owner.is_some())
}

pub(crate) fn returns_to_source(
    control: &StoredChatExecutionControlState,
    source: &AgentHandoffTarget,
) -> bool {
    let mut departed = false;
    for entry in &control.entries {
        let owner = entry.owner.as_deref().unwrap_or(source);
        if owner.agent_id == source.agent_id && owner.executor_id == source.executor_id {
            if departed {
                return true;
            }
        } else {
            departed = true;
        }
    }
    false
}

pub(crate) fn assert_queue_destination(
    expected: &QueueDestination,
    control: &StoredChatExecutionControlState,
    durable: &AgentHandoffTarget,
) -> ExecutionOperationResult<()> {
    let tail = queued_tail_entry(control);
    let actual = tail
        .and_then(|entry| entry.owner.as_deref())
        .unwrap_or(durable);

    let same_selection = expected.tail_entry_id.as_deref() == tail.map(|entry| entry.id.as_str())
        || match &expected.tail_entry_id {
            None => actual == durable,
            Some(id) => {
                control
                    .entries
                    .iter()
                    .find(|entry| &entry.id == id)
                    .and_then(|entry| entry.owner.as_deref())
                    == Some(actual)
            }
        };
    if expected.agent_id != actual.agent_id
        || expected.executor_id != effective_executor_id(actual.executor_id.as_deref())
        || Some(expected.project_path.as_str())
            != actual
                .project_path
                .as_deref()
                .or(durable.project_path.as_deref())
        || !same_selection
    {
        return Err(validation(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "The queue destination or execution settings changed. Review the composer target and send again.",
            409,
        ).into());
    }
    Ok(())
}

pub(crate) fn owner_differs_from_chat(
    owner: &AgentHandoffTarget,
    chat: &ChatRegistryEntry,
) -> bool {
    destination_differs_from_chat(owner, chat)
        || pinned_settings_differ(owner, &current_owner(chat))
}

fn pinned_settings_differ(pinned: &AgentHandoffTarget, actual: &AgentHandoffTarget) -> bool {
    pinned.model != actual.model
        || (!pinned.api_provider_id.is_absent() && pinned.api_provider_id != actual.api_provider_id)
        || (!pinned.model_endpoint_id.is_absent()
            && pinned.model_endpoint_id != actual.model_endpoint_id)
        || (!pinned.model_protocol.is_absent() && pinned.model_protocol != actual.model_protocol)
        || pinned
            .permission_mode
            .is_some_and(|mode| Some(mode) != actual.permission_mode)
        || pinned
            .thinking_mode
            .is_some_and(|mode| Some(mode) != actual.thinking_mode)
        || pinned
            .agent_settings
            .as_ref()
            .is_some_and(|settings| Some(settings) != actual.agent_settings.as_ref())
}

fn destination_differs_from_chat(owner: &AgentHandoffTarget, chat: &ChatRegistryEntry) -> bool {
    owner.agent_id != chat.agent_id
        || effective_executor_id(owner.executor_id.as_deref())
            != effective_executor_id(chat.executor_id.as_deref())
        || owner
            .project_path
            .as_ref()
            .is_some_and(|path| path != &chat.project_path)
}

fn current_owner(chat: &ChatRegistryEntry) -> AgentHandoffTarget {
    AgentHandoffTarget {
        executor_id: Some(effective_executor_id(chat.executor_id.as_deref())),
        project_path: Some(chat.project_path.clone()),
        agent_id: chat.agent_id.clone(),
        model: chat.model.clone(),
        api_provider_id: chat
            .api_provider_id
            .clone()
            .map(NonEmptyTrimmedString::into_string)
            .into(),
        model_endpoint_id: chat
            .model_endpoint_id
            .clone()
            .map(NonEmptyTrimmedString::into_string)
            .into(),
        model_protocol: chat
            .model_protocol
            .map_or(OptionalNullable::NULL, OptionalNullable::some),
        permission_mode: Some(chat.permission_mode),
        thinking_mode: Some(chat.thinking_mode),
        agent_settings: chat.agent_settings_by_id.get(&chat.agent_id).cloned(),
    }
}

#[cfg(test)]
mod tests {
    use garcon_chats::store::NewChatRegistryEntry;
    use garcon_contract::{chat_id::parse_chat_id, preambles::ChatPreambleSelection};
    use serde_json::json;

    use super::*;

    #[test]
    fn scheduled_input_cannot_change_the_queue_destination_or_inherit_other_settings() {
        let chat = NewChatRegistryEntry::new(
            parse_chat_id(&json!("1783725900000000")).unwrap(),
            "synthetic".into(),
            "synthetic-model".into(),
            "/project".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        )
        .entry;
        let owner = current_owner(&chat);
        assert_eq!(
            inherited_owner(QueueOwnerSource::Chat, &owner, &chat).unwrap(),
            owner
        );
        for queued in [
            AgentHandoffTarget {
                agent_id: "other".into(),
                ..owner.clone()
            },
            AgentHandoffTarget {
                executor_id: Some("other".into()),
                ..owner.clone()
            },
            AgentHandoffTarget {
                project_path: Some("/other".into()),
                ..owner.clone()
            },
            AgentHandoffTarget {
                model: "other".into(),
                ..owner.clone()
            },
        ] {
            assert!(inherited_owner(QueueOwnerSource::Chat, &queued, &chat).is_err());
            assert_eq!(
                inherited_owner(QueueOwnerSource::Tail, &queued, &chat).unwrap(),
                queued
            );
        }
    }
}
