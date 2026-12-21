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
    execution_defaults::is_permission_mode_supported,
    executors::{LOCAL_EXECUTOR_ID, effective_executor_id},
    permission_review::{PermissionConfirmation, PermissionDestination, PermissionOperation},
    script_permissions::ScriptTurnProfile,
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
        QueueDirectory, QueueOwnerPlan, QueuePermission, StoredChatExecutionControlState,
        StoredQueueEntry, StoredQueueOwner, next_queued_turn,
    },
    handoff_commands::{
        PromptlessHandoff, QueuedHandoffSuperseded, SelectionRequest, commit_promptless_handoff,
    },
    managed_operation::observer::{ManagedTurnObserver, Watch},
    permission_review::require_review,
    types::{ChatExecutionCommands, ExecutionOperationResult},
};

enum WaitingOn {
    Executor {
        executor: String,
        entry_id: String,
    },
    Recovery {
        source_epoch: String,
        pin: Option<Box<QueuePermission>>,
    },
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

    pub(crate) fn literal_destination(
        &self,
        chat: &str,
        epoch: &str,
    ) -> Option<PermissionDestination> {
        let current = self.support.chats.get_chat(chat)?;
        if current.agent_ownership_epoch != epoch {
            return None;
        }
        self.directory
            .get(&current.agent_id, current.executor_id.as_deref())?
            .literal_execution
            .as_ref()?;
        Some(self.handoffs.permission_source(&current, None))
    }

    pub(crate) fn reconcile_queue_order(
        &self,
        chat: &str,
        before: &StoredChatExecutionControlState,
        after: &mut StoredChatExecutionControlState,
    ) {
        let Some(current) = self.support.chats.get_chat(chat) else {
            return;
        };
        let previous: HashMap<_, _> = before
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                (
                    entry.id.as_str(),
                    index.checked_sub(1).map(|i| before.entries[i].id.as_str()),
                )
            })
            .collect();
        let mut prior: Option<&StoredQueueEntry> = None;
        for entry in &mut after.entries {
            if previous.get(entry.id.as_str()).copied() != Some(prior.map(|item| item.id.as_str()))
                && let Some(pin) = entry
                    .owner
                    .as_mut()
                    .and_then(|owner| owner.permission.as_mut())
            {
                let source = match prior
                    .and_then(|item| item.owner.as_ref())
                    .and_then(|owner| owner.permission.as_ref())
                {
                    Some(predecessor) => Some(predecessor.confirmation.target.clone()),
                    None if prior.is_none() => {
                        Some(self.handoffs.permission_source(&current, None))
                    }
                    None => None,
                };
                if let Some(source) = source {
                    reconcile_predecessor(
                        pin,
                        source,
                        &current.agent_ownership_epoch,
                        prior.is_none(),
                    );
                }
            }
            prior = Some(entry);
        }
    }

    pub(crate) fn check_admission(
        &self,
        chat: &str,
        control: &StoredChatExecutionControlState,
        owner: &StoredQueueOwner,
    ) -> ExecutionOperationResult<()> {
        let Some(pin) = &owner.permission else {
            return Ok(());
        };
        let current = self
            .support
            .chats
            .get_chat(chat)
            .ok_or_else(stale_permission)?;
        let tail = queued_tail_entry(control).and_then(|entry| entry.owner.as_deref());
        if current.agent_ownership_epoch != pin.confirmation.agent_ownership_epoch
            || tail.is_none() != pin.durable_source
            || self.handoffs.permission_source(&current, tail) != pin.confirmation.source
            || self.handoffs.permission_destination(&current, owner)? != pin.confirmation.target
        {
            return Err(stale_permission());
        }
        Ok(())
    }

    pub(crate) fn needs_dispatch_check(&self, chat: &str, owner: &StoredQueueOwner) -> bool {
        self.support.chats.get_chat(chat).is_some_and(|source| {
            owner_differs_from_chat(owner, &source)
                || self.dispatch_permission(&source, owner).is_err()
        })
    }

    fn dispatch_permission(
        &self,
        chat: &ChatRegistryEntry,
        owner: &StoredQueueOwner,
    ) -> ExecutionOperationResult<Option<Box<PermissionConfirmation>>> {
        let Some(pin) = &owner.permission else {
            return Ok(None);
        };
        let source = self.handoffs.permission_source(chat, None);
        let target = self.handoffs.permission_destination(chat, owner)?;
        if let Some(integration) = self
            .directory
            .get(&owner.agent_id, owner.executor_id.as_deref())
            && !is_permission_mode_supported(
                target.permission_mode,
                &integration.descriptor.supported_permission_modes,
            )
        {
            return Err(stale_permission());
        }
        checked_permission(pin, source, target, &chat.agent_ownership_epoch)
            .map(|value| Some(Box::new(value)))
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
        profile: ScriptTurnProfile,
        deadline: f64,
    ) -> ExecutionOperationResult<Option<QueueOwnerPlan>> {
        let chat =
            self.support.chats.get_chat(&input.chat_id).ok_or_else(|| {
                validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
            })?;
        if let Some((entry, _)) =
            control.queued_submission(&input.transcript_view_id, &input.client_message_id)
        {
            return Ok(entry.owner.clone().map(|entry| QueueOwnerPlan {
                entry,
                pin_inherited: None,
            }));
        }
        let browser = profile == ScriptTurnProfile::Interactive;
        if input.permission_confirmation.is_some() && (!browser || input.handoff.is_none()) {
            return Err(stale_permission());
        }
        let tail = queued_tail_entry(control).and_then(|entry| entry.owner.as_ref());
        let preceding = tail.map(|owner| &**owner);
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
                self.resolve_owner(
                    handoff,
                    &chat,
                    preceding.unwrap_or(&durable),
                    browser,
                    deadline,
                )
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
        let literal_source = !chat.permission_mode.is_bypass()
            && self
                .directory
                .get(&chat.agent_id, chat.executor_id.as_deref())
                .is_some_and(|integration| integration.literal_execution.is_some());
        let mut entry = StoredQueueOwner::from(owner);
        if literal_source
            && tail.is_none_or(|prior| prior.directory == QueueDirectory::LiteralCommand)
        {
            entry.directory = if input.handoff.is_some() {
                QueueDirectory::LiteralPredecessor
            } else {
                QueueDirectory::LiteralCommand
            };
        }
        if browser {
            let source = self.handoffs.permission_source(&chat, preceding);
            if tail
                .and_then(|owner| owner.permission.as_ref())
                .is_some_and(|pin| pin.confirmation.target != source)
            {
                return Err(stale_permission());
            }
            let confirmation = PermissionConfirmation {
                operation: PermissionOperation::Queue,
                chat_id: input.chat_id.to_string(),
                request_id: Some(input.client_message_id.clone()),
                agent_ownership_epoch: chat.agent_ownership_epoch.clone(),
                source,
                target: self.handoffs.permission_destination(&chat, &entry)?,
            };
            if input.handoff.is_some() {
                let integration = self
                    .directory
                    .require(&entry.agent_id, entry.executor_id.as_deref())?;
                require_review(
                    confirmation.clone(),
                    &integration.descriptor.supported_permission_modes,
                    input.permission_confirmation.as_deref(),
                )?;
            }
            entry.permission = Some(Box::new(QueuePermission {
                confirmation,
                durable_source: preceding.is_none(),
                committed_epoch: Default::default(),
            }));
        }
        let pin_inherited =
            if input.handoff.is_some() && control.entries.iter().any(|item| item.owner.is_none()) {
                let mut inherited = if literal_source {
                    StoredQueueOwner::literal_command(durable)
                } else {
                    StoredQueueOwner::from(durable)
                };
                if browser {
                    let destination = self.handoffs.permission_source(&chat, None);
                    inherited.permission = Some(Box::new(QueuePermission {
                        confirmation: PermissionConfirmation {
                            operation: PermissionOperation::Queue,
                            chat_id: input.chat_id.to_string(),
                            request_id: None,
                            agent_ownership_epoch: chat.agent_ownership_epoch.clone(),
                            source: destination.clone(),
                            target: destination,
                        },
                        durable_source: true,
                        committed_epoch: Default::default(),
                    }));
                }
                Some(inherited)
            } else {
                None
            };
        Ok(Some(QueueOwnerPlan {
            entry,
            pin_inherited,
        }))
    }

    async fn resolve_owner(
        &self,
        request: &AgentHandoffRequest,
        chat: &ChatRegistryEntry,
        followed: &AgentHandoffTarget,
        browser: bool,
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
                    require_explicit_bypass: browser,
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
                    this.wait_for_recovery(&chat, &source.agent_ownership_epoch, None);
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
                    .as_ref()
                    .filter(|owner| this.needs_dispatch_check(&chat, owner))
                else {
                    return Ok(true);
                };
                if let Some(watch) = queued_handoff_barrier(
                    coordinator.managed_observer().as_deref(),
                    &chat,
                    target,
                    &source,
                ) {
                    coordinator.resume_handoff_on_settlement(&chat, &watch);
                    return Ok(false);
                }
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
                        if this.wait_after_failure(
                            &chat,
                            &entry.id,
                            &source.agent_ownership_epoch,
                            target,
                            error.as_ref(),
                        ) =>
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
        target: &StoredQueueOwner,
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
        let queue_permission = self.dispatch_permission(source, target)?;
        if !owner_differs_from_chat(target, source) {
            return Ok(true);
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
                target: (**target).clone(),
                expected_agent_ownership_epoch: source.agent_ownership_epoch.clone(),
            })),
            signal: self.handoffs.shutdown_signal(),
            deadline,
            queue_entry: Some(entry.id.clone()),
            permission_confirmation: None,
            queue_permission,
        })
        .await?;
        if let Some(pin) = &target.permission
            && let Some(current) = self.support.chats.get_chat(chat)
        {
            pin.committed_epoch
                .replace(Some(current.agent_ownership_epoch));
        }
        Ok(true)
    }

    fn wait_after_failure(
        &self,
        chat: &str,
        entry: &str,
        source_epoch: &str,
        target: &StoredQueueOwner,
        error: &(dyn std::error::Error + 'static),
    ) -> bool {
        let domain = as_domain_error(error);
        if let Some(pending) =
            domain.filter(|error| error.code == ErrorCode::OWNERSHIP_TRANSFER_PENDING)
        {
            let pin = pending
                .cause
                .as_ref()
                .and_then(|_| target.permission.clone());
            self.wait_for_recovery(chat, source_epoch, pin);
            return true;
        }
        let retryable = domain.is_some_and(|error| error.retryable)
            || as_agent_call_error(error)
                .is_some_and(|call| call.outcome != AgentDeliveryOutcome::Rejected);
        retryable && self.wait_for_executor(chat, entry, target)
    }

    fn wait_for_recovery(&self, chat: &str, source_epoch: &str, pin: Option<Box<QueuePermission>>) {
        self.waiting.borrow_mut().insert(
            chat.to_owned(),
            WaitingOn::Recovery {
                source_epoch: source_epoch.to_owned(),
                pin,
            },
        );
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
        matches!(
            self.waiting.borrow().get(chat),
            Some(WaitingOn::Recovery { .. })
        )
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
        if !self.awaiting_recovery(chat) {
            return false;
        }
        let recovered = self.waiting.borrow_mut().remove(chat);
        if let Some(WaitingOn::Recovery {
            source_epoch,
            pin: Some(pin),
        }) = recovered
            && let Some(current) = self.support.chats.get_chat(chat)
        {
            let destination = self.handoffs.permission_source(&current, None);
            record_recovered_owner(
                &pin,
                &source_epoch,
                &destination,
                &current.agent_ownership_epoch,
            );
        }
        true
    }
}

fn record_recovered_owner(
    pin: &QueuePermission,
    source_epoch: &str,
    owner: &PermissionDestination,
    epoch: &str,
) {
    if source_epoch != epoch
        && pin.confirmation.target == *owner
        && pin.committed_epoch.borrow().is_none()
    {
        pin.committed_epoch.replace(Some(epoch.to_owned()));
    }
}

pub(crate) fn settle_literal_queue(
    control: &mut StoredChatExecutionControlState,
    previous: &PermissionDestination,
    settled: &str,
    epoch: &str,
) {
    for entry in &mut control.entries {
        let Some(owner) = entry.owner.as_mut() else {
            continue;
        };
        if let Some(pin) = owner.permission.as_mut() {
            settle_literal_permission(pin, previous, settled, epoch, owner.directory);
        }
        if owner.directory != QueueDirectory::LiteralCommand {
            break;
        }
    }
}

fn settle_literal_permission(
    pin: &mut QueuePermission,
    previous: &PermissionDestination,
    settled: &str,
    epoch: &str,
    directory: QueueDirectory,
) {
    let confirmation = &mut pin.confirmation;
    if directory == QueueDirectory::Pinned
        || confirmation.agent_ownership_epoch != epoch
        || confirmation.source != *previous
        || previous.permission_mode.is_bypass()
        || confirmation.target.permission_mode.is_bypass()
        || pin.committed_epoch.borrow().is_some()
        || require_review(
            confirmation.clone(),
            &[confirmation.target.permission_mode],
            None,
        )
        .is_err()
    {
        return;
    }
    if directory == QueueDirectory::LiteralCommand {
        if confirmation.target != *previous {
            return;
        }
        confirmation.target.project_path = settled.to_owned();
    }
    confirmation.source.project_path = settled.to_owned();
}

fn stale_permission() -> Box<dyn std::error::Error> {
    validation(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "Queued permissions or destination changed. Review the queued message before sending again.",
        409,
    ).into()
}

fn checked_permission(
    pin: &QueuePermission,
    source: PermissionDestination,
    target: PermissionDestination,
    epoch: &str,
) -> ExecutionOperationResult<PermissionConfirmation> {
    let approved = &pin.confirmation;
    if approved.target != target {
        return Err(stale_permission());
    }
    if let Some(committed) = pin.committed_epoch.borrow().as_deref() {
        if source != target || epoch != committed {
            return Err(stale_permission());
        }
        return Ok(approved.clone());
    }
    if source != approved.source || (pin.durable_source && epoch != approved.agent_ownership_epoch)
    {
        return Err(stale_permission());
    }
    let mut actual = approved.clone();
    actual.agent_ownership_epoch = epoch.to_owned();
    Ok(actual)
}

fn reconcile_predecessor(
    pin: &mut QueuePermission,
    source: PermissionDestination,
    epoch: &str,
    durable: bool,
) {
    let approved = &pin.confirmation;
    if source.permission_mode.is_bypass()
        || approved.source.permission_mode.is_bypass()
        || approved.target.permission_mode.is_bypass()
        || pin.committed_epoch.borrow().is_some()
    {
        return;
    }
    let modes = [approved.target.permission_mode];
    if require_review(approved.clone(), &modes, None).is_err() {
        return;
    }
    let mut reordered = approved.clone();
    reordered.source = source;
    reordered.agent_ownership_epoch = epoch.to_owned();
    if require_review(reordered.clone(), &modes, None).is_ok() {
        pin.confirmation = reordered;
        pin.durable_source = durable;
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

pub(crate) fn queued_handoff_barrier(
    observer: Option<&ManagedTurnObserver>,
    chat: &str,
    target: &AgentHandoffTarget,
    source: &ChatRegistryEntry,
) -> Option<Rc<Watch>> {
    if destination_differs_from_chat(target, source) {
        observer?.pending(chat)
    } else {
        None
    }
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

    use garcon_contract::chat_modes::PermissionMode;

    fn queue_pin(mode: PermissionMode) -> QueuePermission {
        let source = PermissionDestination {
            agent_id: "first".into(),
            executor_id: "local".into(),
            project_path: "/project".into(),
            model: "model".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            provider_revision: None,
            permission_mode: PermissionMode::Default,
        };
        QueuePermission {
            confirmation: PermissionConfirmation {
                operation: PermissionOperation::Queue,
                chat_id: "1783725900000000".into(),
                request_id: Some("message".into()),
                agent_ownership_epoch: "original".into(),
                target: PermissionDestination {
                    agent_id: "second".into(),
                    permission_mode: mode,
                    ..source.clone()
                },
                source,
            },
            durable_source: false,
            committed_epoch: Default::default(),
        }
    }

    #[test]
    fn queue_review_binds_request_and_predecessor_and_stays_private() {
        let pin = queue_pin(PermissionMode::BypassPermissions);
        let approved = &pin.confirmation;
        let modes = [PermissionMode::BypassPermissions];
        let challenge = require_review(approved.clone(), &modes, None).unwrap_err();
        assert!(challenge.is::<crate::permission_review::PermissionReviewRequired>());
        require_review(approved.clone(), &modes, Some(approved)).unwrap();
        let mut changed = approved.clone();
        changed.source.provider_revision = Some(4);
        assert!(require_review(changed, &modes, Some(approved)).is_err());
        let mut changed = approved.clone();
        changed.request_id = Some("different".into());
        assert!(require_review(changed, &modes, Some(approved)).is_err());
        let request: AgentHandoffRequest = serde_json::from_value(json!({
            "expectedAgentOwnershipEpoch": "original",
            "target": { "agentId": "second", "model": "model", "executorId": "local" }
        }))
        .unwrap();
        let expected = serde_json::to_value(&request.target).unwrap();
        let mut stored = StoredQueueOwner::from(request.target);
        stored.permission = Some(Box::new(pin));
        assert_eq!(serde_json::to_value(stored).unwrap(), expected);
    }

    #[test]
    fn approved_switch_follows_the_queued_predecessor_once() {
        let pin = queue_pin(PermissionMode::ManualBypass);
        let approved = &pin.confirmation;
        let target = approved.target.clone();
        let actual =
            checked_permission(&pin, approved.source.clone(), target.clone(), "next").unwrap();
        assert_eq!(actual.agent_ownership_epoch, "next");
        assert_eq!(actual.source, approved.source);
        assert!(checked_permission(&pin, target.clone(), target.clone(), "next").is_err());
        pin.committed_epoch.replace(Some("switched".into()));
        assert!(checked_permission(&pin, target.clone(), target.clone(), "switched").is_ok());
        assert!(checked_permission(&pin, target.clone(), target, "replaced").is_err());
    }

    #[test]
    fn unavailable_source_keeps_its_route_and_cannot_mask_revision_drift() {
        let mut pin = queue_pin(PermissionMode::Default);
        pin.durable_source = true;
        let source = &mut pin.confirmation.source;
        source.executor_id = "offline".into();
        source.api_provider_id = Some("removed".into());
        source.model_endpoint_id = Some("previous".into());
        let unavailable = source.clone();
        let target = pin.confirmation.target.clone();
        let dispatch =
            checked_permission(&pin, unavailable.clone(), target.clone(), "original").unwrap();
        assert_eq!(dispatch.source, unavailable);
        assert_eq!(dispatch.target, target);
        let mut changed = unavailable.clone();
        changed.executor_id = "local".into();
        assert!(checked_permission(&pin, changed, target.clone(), "original").is_err());
        pin.confirmation.source.provider_revision = Some(7);
        assert!(checked_permission(&pin, unavailable, target, "original").is_err());
    }

    #[test]
    fn permission_drift_blocks_dispatch_before_and_after_inheritance() {
        let mut pin = queue_pin(PermissionMode::BypassPermissions);
        pin.durable_source = true;
        let source = pin.confirmation.source.clone();
        let target = pin.confirmation.target.clone();
        assert!(checked_permission(&pin, source.clone(), target.clone(), "new").is_err());
        let mut predecessor = source.clone();
        predecessor.permission_mode = PermissionMode::Plan;
        assert!(checked_permission(&pin, predecessor, target.clone(), "original").is_err());
        let mut moved = target.clone();
        moved.project_path = "/other".into();
        assert!(checked_permission(&pin, source, moved, "original").is_err());
        pin.confirmation.source = target.clone();
        pin.durable_source = false;
        let mut changed = target.clone();
        changed.provider_revision = Some(2);
        assert!(checked_permission(&pin, changed.clone(), changed, "next").is_err());
        assert!(checked_permission(&pin, target.clone(), target, "next").is_ok());
    }

    #[test]
    fn reorder_allows_ordinary_switches_but_cannot_reuse_a_review() {
        let mut pin = queue_pin(PermissionMode::Default);
        let mut predecessor = pin.confirmation.source.clone();
        predecessor.agent_id = "third".into();
        let target = pin.confirmation.target.clone();
        reconcile_predecessor(&mut pin, predecessor.clone(), "next", true);
        let reordered = checked_permission(&pin, predecessor.clone(), target, "next").unwrap();
        assert_eq!(reordered.source, predecessor);
        for mode in [
            PermissionMode::AcceptEdits,
            PermissionMode::BypassPermissions,
        ] {
            pin = queue_pin(mode);
            reconcile_predecessor(&mut pin, predecessor.clone(), "next", true);
            assert!(
                checked_permission(
                    &pin,
                    predecessor.clone(),
                    pin.confirmation.target.clone(),
                    "next"
                )
                .is_err()
            );
        }
    }

    #[test]
    fn settled_literal_folder_follows_commands_but_preserves_the_switch_target() {
        let mut switch = queue_pin(PermissionMode::Default);
        let source = switch.confirmation.source.clone();
        let target = switch.confirmation.target.clone();
        let mut command = switch.clone();
        command.confirmation.target = source.clone();
        let mut settled = source.clone();
        settled.project_path = "/project/next".into();
        settle_literal_permission(
            &mut command,
            &source,
            &settled.project_path,
            "original",
            QueueDirectory::LiteralCommand,
        );
        settle_literal_permission(
            &mut switch,
            &source,
            &settled.project_path,
            "original",
            QueueDirectory::LiteralPredecessor,
        );
        assert!(checked_permission(&command, settled.clone(), settled.clone(), "original").is_ok());
        assert!(checked_permission(&switch, settled.clone(), target, "original").is_ok());
        assert!(checked_permission(&switch, settled.clone(), settled, "original").is_err());
    }

    #[test]
    fn literal_settlement_cannot_rewrite_reviewed_or_stale_permissions() {
        for mode in [
            PermissionMode::ManualBypass,
            PermissionMode::BypassPermissions,
            PermissionMode::AcceptEdits,
        ] {
            let mut pin = queue_pin(mode);
            let original = pin.confirmation.clone();
            settle_literal_permission(
                &mut pin,
                &original.source,
                "/next",
                "original",
                QueueDirectory::LiteralPredecessor,
            );
            assert_eq!(pin.confirmation, original);
        }
        let mut pin = queue_pin(PermissionMode::Default);
        let original = pin.confirmation.clone();
        settle_literal_permission(
            &mut pin,
            &original.source,
            "/next",
            "replaced",
            QueueDirectory::LiteralPredecessor,
        );
        settle_literal_permission(
            &mut pin,
            &original.source,
            "/next",
            "original",
            QueueDirectory::Pinned,
        );
        assert_eq!(pin.confirmation, original);
        let mut changed = original.source.clone();
        changed.provider_revision = Some(4);
        settle_literal_permission(
            &mut pin,
            &changed,
            "/next",
            "original",
            QueueDirectory::LiteralPredecessor,
        );
        assert_eq!(pin.confirmation, original);
    }

    #[test]
    fn literal_commands_cannot_move_bypass_with_the_working_directory() {
        for mode in [
            PermissionMode::ManualBypass,
            PermissionMode::BypassPermissions,
        ] {
            let mut pin = queue_pin(mode);
            pin.confirmation.source = pin.confirmation.target.clone();
            let original = pin.confirmation.clone();
            settle_literal_permission(
                &mut pin,
                &original.source,
                "/next",
                "original",
                QueueDirectory::LiteralCommand,
            );
            assert_eq!(pin.confirmation, original);
            let mut moved = original.source;
            moved.project_path = "/next".into();
            assert!(checked_permission(&pin, moved.clone(), moved, "original").is_err());
        }
    }

    #[test]
    fn recovery_marks_only_the_waiting_entry_and_matching_new_owner() {
        let pin = queue_pin(PermissionMode::BypassPermissions);
        let waiting = pin.clone();
        let other = queue_pin(PermissionMode::BypassPermissions);
        let target = pin.confirmation.target.clone();
        let mut changed = target.clone();
        changed.provider_revision = Some(2);
        record_recovered_owner(&waiting, "original", &changed, "next");
        record_recovered_owner(&waiting, "original", &target, "original");
        assert!(pin.committed_epoch.borrow().is_none());
        record_recovered_owner(&waiting, "original", &target, "next");
        assert!(checked_permission(&pin, target.clone(), target.clone(), "next").is_ok());
        assert!(checked_permission(&other, target.clone(), target.clone(), "next").is_err());
        assert!(checked_permission(&pin, target.clone(), target, "later").is_err());
    }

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
