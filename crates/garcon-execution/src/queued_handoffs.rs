use std::{cell::RefCell, collections::HashMap, rc::Rc};

use garcon_base::domain_error::as_domain_error;
use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    chat_command_contracts::{
        AgentHandoffCommandRequest, AgentHandoffRequest, AgentHandoffTarget,
        QueueEntryCreateCommandRequest,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    executors::effective_executor_id,
};
use garcon_js::OptionalNullable;
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};
use tokio_util::sync::CancellationToken;

use crate::{
    agent_handoff_service::AgentHandoffService,
    agent_handoff_target::ResolveHandoffTarget,
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    catalog_service::AgentCatalogService,
    chat_execution_coordinator::ChatExecutionCoordinator,
    command_support::{CommandSupport, validation},
    control_state::{QueueOwnerPlan, StoredChatExecutionControlState, next_queued_turn},
    handoff_commands::{PromptlessHandoff, QueuedHandoffSuperseded, commit_promptless_handoff},
    types::{ChatExecutionCommands, ExecutionOperationResult},
};

#[derive(PartialEq)]
enum WaitingOn {
    Executor(String),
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
    capabilities: CatalogCapabilities,
    waiting: RefCell<HashMap<String, WaitingOn>>,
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
            capabilities: CatalogCapabilities::new(directory, catalog),
            waiting: RefCell::default(),
        }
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
        let entries = &control.entries;
        if input.handoff.is_none()
            && let Some(entry) = entries.iter().find(|entry| {
                entry.submission.as_ref().is_some_and(|submission| {
                    submission.client_message_id == input.client_message_id
                        && submission.transcript_view_id == input.transcript_view_id
                })
            })
        {
            return Ok(entry.owner.as_deref().cloned().map(|entry| QueueOwnerPlan {
                entry,
                pin_inherited: None,
            }));
        }
        let preceding = entries
            .iter()
            .rev()
            .filter(|entry| {
                entry.submission.as_ref().is_none_or(|submission| {
                    submission.client_message_id != input.client_message_id
                })
            })
            .find_map(|entry| entry.owner.as_deref());
        let durable = current_owner(&chat);
        let owner = match &input.handoff {
            None if preceding.is_none() => return Ok(None),
            None => match source {
                QueueOwnerSource::Tail => preceding.cloned().unwrap_or_else(|| durable.clone()),
                QueueOwnerSource::Chat => durable.clone(),
            },
            Some(handoff) => {
                self.resolve_owner(handoff, &chat, preceding.unwrap_or(&durable), deadline)
                    .await?
            }
        };
        if owner_differs_from_chat(&owner, &chat) {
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
            pin_inherited: input.handoff.as_ref().map(|_| durable),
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
        let same_executor = followed.executor_id.as_deref() == Some(executor.as_str());
        if same_executor {
            if request.target.project_path.is_none() {
                request.target.project_path = followed.project_path.clone();
            }
        } else if request.target.project_path.is_none() {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "A queued handoff to another executor must name its folder.",
                400,
            )
            .into());
        }
        request.target.executor_id = Some(executor.clone());
        let target = self
            .handoffs
            .resolve_queued_selection(
                ResolveHandoffTarget {
                    chat,
                    handoff: &request,
                    require_explicit_bypass: false,
                    deadline,
                    signal: None,
                },
                executor,
            )
            .await?;
        if same_executor
            && target.agent_id == followed.agent_id
            && target.project_path == followed.project_path
        {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "A queued handoff target must differ from the owner the message follows.",
                400,
            )
            .into());
        }
        Ok(AgentHandoffTarget {
            executor_id: target.executor_id.as_option().cloned(),
            project_path: target.project_path,
            agent_id: target.agent_id,
            model: target.model,
            api_provider_id: target.api_provider_id.into(),
            model_endpoint_id: target.model_endpoint_id.into(),
            model_protocol: target.model_protocol.into(),
            permission_mode: Some(target.permission_mode),
            thinking_mode: Some(target.thinking_mode),
            agent_settings: Some(target.agent_settings),
        })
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
                if coordinator.shutting_down() {
                    return Ok(false);
                }
                this.forget(&chat);
                let Some(source) = this.support.chats.get_chat(&chat) else {
                    return Ok(false);
                };
                let control = coordinator.read_chat_execution_control(&chat).await?;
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
                let executor = effective_executor_id(target.executor_id.as_deref());
                let result = commit_promptless_handoff(PromptlessHandoff {
                    support: &this.support,
                    coordinator: &coordinator,
                    service: &this.handoffs,
                    input: AgentHandoffCommandRequest {
                        chat_id: chat.clone(),
                        client_request_id: uuid::Uuid::new_v4().to_string(),
                        handoff: AgentHandoffRequest {
                            target: target.clone(),
                            expected_agent_ownership_epoch: source.agent_ownership_epoch.clone(),
                        },
                    },
                    source,
                    signal: CancellationToken::new(),
                    deadline,
                    queue_entry: Some(entry_id),
                })
                .await;
                let proceed = match result {
                    Ok(()) => true,
                    Err(error) if error.is::<QueuedHandoffSuperseded>() => true,
                    Err(error) => {
                        let domain = as_domain_error(error.as_ref());
                        if domain.is_some_and(|error| {
                            error.code == ErrorCode::OWNERSHIP_TRANSFER_PENDING
                        }) {
                            this.waiting
                                .borrow_mut()
                                .insert(chat.to_string(), WaitingOn::Recovery);
                            false
                        } else if domain.is_some_and(|error| error.retryable)
                            && !this.manager.is_ready(&executor)
                            && this
                                .manager
                                .list()
                                .iter()
                                .any(|item| item.id == executor && item.enabled)
                        {
                            this.waiting
                                .borrow_mut()
                                .insert(chat.to_string(), WaitingOn::Executor(executor));
                            false
                        } else {
                            !coordinator
                                .fail_queued_handoff(&chat, entry, error.as_ref())
                                .await?
                        }
                    }
                };
                coordinator
                    .release_transcript_snapshot(&reservation)
                    .await?;
                Ok(proceed)
            })
            .await
    }

    pub(crate) fn forget(&self, chat: &str) {
        self.waiting.borrow_mut().remove(chat);
    }

    pub(crate) fn take_executor_ready(&self, executor: &str) -> Vec<String> {
        let mut ready = Vec::new();
        self.waiting.borrow_mut().retain(|chat, waiting| {
            if matches!(waiting, WaitingOn::Executor(target) if target == executor) {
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

pub(crate) fn owner_differs_from_chat(
    owner: &AgentHandoffTarget,
    chat: &ChatRegistryEntry,
) -> bool {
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
        api_provider_id: chat.api_provider_id.clone().into(),
        model_endpoint_id: chat.model_endpoint_id.clone().into(),
        model_protocol: chat
            .model_protocol
            .map_or(OptionalNullable::NULL, OptionalNullable::some),
        permission_mode: Some(chat.permission_mode),
        thinking_mode: Some(chat.thinking_mode),
        agent_settings: chat.agent_settings_by_id.get(&chat.agent_id).cloned(),
    }
}
