use std::rc::Rc;

use garcon_base::log::create_logger;
use garcon_chats::{registry_contracts::ChatRegistryEntry, store::ChatRegistryProjectPathUpdate};
use garcon_contract::{
    chat_command_contracts::{ProjectPathPatchRequest, ProjectPathPatchResponse},
    chat_id::ChatId,
    error_codes::ErrorCode,
    executors::effective_executor_id,
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::{
    domain_error::DomainError, producer::AgentEstablishedSession, transcript::AgentNativeSessionRef,
};
use garcon_js::OptionalNullable;

use crate::{
    agent_registry::AgentRegistry,
    command_project_path::resolve_updated_project_path,
    command_support::validation,
    command_validation_error::CommandValidationError,
    control_state::StoredQueueEntryStatus,
    execution_errors::execution_domain_error,
    project_path_update_transaction::{
        ProjectPathTransaction, run_project_path_update_transaction,
    },
    session_types::PrepareProjectPathUpdateRequest,
    types::ExecutionOperationResult,
};
use garcon_remote_client::executor_manager::ExecutorManager;

use super::SessionCommands;

impl SessionCommands {
    pub async fn update_project_path(
        self: &Rc<Self>,
        input: ProjectPathPatchRequest,
        agents: Rc<AgentRegistry>,
        executors: Rc<ExecutorManager>,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        self.assert_no_pending_handoff(input.chat_id.as_str())?;
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |_| async move {
                owner
                    .update_project_path_locked(input, &agents, &executors)
                    .await
            })
            .await
    }

    async fn update_project_path_locked(
        &self,
        input: ProjectPathPatchRequest,
        agents: &AgentRegistry,
        executors: &ExecutorManager,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        let chat_id = input.chat_id;
        self.assert_no_pending_handoff(chat_id.as_str())?;
        let chat = self
            .support
            .chats
            .get_chat(&chat_id)
            .ok_or_else(missing_chat)?;
        let executor = chat.executor_id.as_deref();
        if effective_executor_id(executor) != input.expected_executor_id
            || chat.agent_ownership_epoch != input.expected_agent_ownership_epoch
            || chat.project_path != input.expected_project_path
        {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The chat target changed. Close and reopen the folder picker before changing its path.",
                409,
            ).into());
        }
        self.directory.require_ready(executor)?;
        if !self
            .directory
            .get(&chat.agent_id, executor)
            .is_some_and(|integration| integration.descriptor.supports_project_path_update)
        {
            return Err(validation(
                ErrorCode::PROJECT_PATH_UPDATE_UNSUPPORTED,
                format!(
                    "Project path updates are not supported for agent: {}",
                    chat.agent_id
                ),
                422,
            )
            .into());
        }
        let next_path = resolve_updated_project_path(&input.project_path, |path| {
            executors.inspect_project(path, executor, None)
        })
        .await?;
        if next_path == chat.project_path {
            return Ok(ProjectPathPatchResponse {
                success: true,
                chat_id,
                project_path: chat.project_path.clone(),
                effective_project_key: next_path,
                previous_project_path: chat.project_path,
            });
        }

        let reservation = self
            .queue
            .reserve_transcript_snapshot(&chat_id)
            .map_err(|error| {
                if execution_domain_error(error.as_ref())
                    .is_some_and(|error| error.code == ErrorCode::SESSION_BUSY)
                {
                    chat_not_idle(
                        "Cannot update project path while a turn is being prepared or finalized",
                    )
                    .into()
                } else {
                    error
                }
            })?;
        let result = self
            .relocate_project(chat_id, &chat, agents, next_path)
            .await;
        self.queue.release_transcript_snapshot(&reservation).await?;
        result
    }

    fn assert_no_pending_handoff(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if (self.ownership_transfer_pending)(chat_id) && self.support.chats.has_chat(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        Ok(())
    }

    async fn relocate_project(
        &self,
        chat_id: ChatId,
        chat: &ChatRegistryEntry,
        agents: &AgentRegistry,
        next_path: String,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        if agents.is_agent_session_running(
            &chat.agent_id,
            chat.agent_session_id.as_deref(),
            chat.executor_id.as_deref(),
        ) {
            return Err(chat_not_idle("Cannot update project path while a turn is running").into());
        }
        let control = self.queue.read_chat_execution_control(&chat_id).await?;
        if control
            .entries
            .iter()
            .any(|entry| entry.status == StoredQueueEntryStatus::Steering)
        {
            return Err(chat_not_idle(
                "Cannot update project path while queued guidance is being delivered",
            )
            .into());
        }
        let key = self.transcripts.capture_chat_key(&chat_id)?;
        self.support.adoption.ensure(&key, None).await?;
        let _pin = self.transcripts.ensure_open_pinned(&key).await?;
        let active = self
            .support
            .chats
            .get_chat(&chat_id)
            .ok_or_else(missing_chat)?;
        let native = self
            .native_session_for_path_update(&chat_id, &active, agents)
            .await?;
        let logger = create_logger("commands:sessions");
        let event = ChatProjectPathUpdatedPayload {
            chat_id: chat_id.to_string(),
            project_path: next_path.clone(),
            effective_project_key: next_path,
            previous_project_path: active.project_path.clone(),
        };
        let updated = run_project_path_update_transaction(
            ProjectPathTransaction {
                chat_id: &chat_id,
                agent_id: &active.agent_id,
                fallback_native_session: if native == active.native_session {
                    OptionalNullable::ABSENT
                } else {
                    native.clone().into()
                },
                logger: &logger,
            },
            agents.prepare_project_path_update(
                &self.support.chats,
                &active.agent_id,
                PrepareProjectPathUpdateRequest {
                    chat_id: chat_id.clone(),
                    agent_session_id: active.agent_session_id,
                    previous_project_path: active.project_path,
                    next_project_path: event.project_path.clone(),
                    native_session: native,
                },
            ),
            async |native| {
                let publish_session = !native.is_absent();
                Ok(self
                    .support
                    .chats
                    .update_project_path(
                        &chat_id,
                        ChatRegistryProjectPathUpdate {
                            path: event.clone(),
                            native_session: native,
                        },
                    )
                    .await?
                    .map(|updated| (updated.entry, publish_session)))
            },
            |(entry, publish_session)| {
                if *publish_session
                    && let Some(session) = entry
                        .agent_session_id
                        .as_deref()
                        .filter(|id| !id.is_empty())
                {
                    agents.publish_session_fact(
                        &chat_id,
                        AgentEstablishedSession {
                            agent_session_id: session.into(),
                            native_session: entry.native_session.clone(),
                            native_seed_receipt: entry.native_seed_receipt.clone(),
                        },
                    )?;
                }
                Ok(())
            },
        )
        .await?
        .ok_or_else(missing_chat)?;
        self.queue.discard_pending_chat_input(&chat_id).await?;
        Ok(ProjectPathPatchResponse {
            success: true,
            chat_id,
            project_path: updated.0.project_path,
            effective_project_key: event.effective_project_key,
            previous_project_path: event.previous_project_path,
        })
    }

    async fn native_session_for_path_update(
        &self,
        chat_id: &ChatId,
        active: &ChatRegistryEntry,
        agents: &AgentRegistry,
    ) -> ExecutionOperationResult<Option<AgentNativeSessionRef>> {
        if let Some(native) = active.native_session.clone() {
            return Ok(Some(native));
        }
        let resolved = agents.resolve_native_session(active, chat_id).await?;
        if resolved.is_none()
            && self
                .directory
                .get(&active.agent_id, active.executor_id.as_deref())
                .is_some_and(|integration| {
                    integration
                        .descriptor
                        .requires_native_path_for_project_path_update
                })
        {
            return Err(CommandValidationError::new(
                ErrorCode::PROJECT_PATH_NATIVE_PATH_UNRESOLVED,
                "Cannot update the project path until the native session can be resolved",
                409,
                true,
            )
            .into());
        }
        Ok(resolved)
    }
}

fn missing_chat() -> CommandValidationError {
    validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
}

fn chat_not_idle(message: &str) -> CommandValidationError {
    CommandValidationError::new(ErrorCode::CHAT_NOT_IDLE, message, 409, true)
}
