use std::rc::Rc;

use futures::TryFutureExt;
use garcon_base::log::{Logger, create_logger};
use garcon_chats::{
    registry_contracts::ChatRegistryEntry,
    store::{
        ChatOwnership, ChatRegistryProjectPathUpdate, ProjectMoveRetry, ProjectPathConfirmation,
        ProjectSettingsNotification, ProjectWorkerReplaced, RegistryError, WriteOutcome,
    },
};
use garcon_contract::{
    chat_command_contracts::{ProjectPathPatchRequest, ProjectPathPatchResponse},
    chat_id::ChatId,
    chat_modes::PermissionMode,
    error_codes::ErrorCode,
    executors::effective_executor_id,
    permission_review::{PermissionConfirmation, PermissionDestination, PermissionOperation},
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::{
    domain_error::DomainError, integration::AgentIntegration, producer::AgentEstablishedSession,
    resources::AgentResourceScope, transcript::AgentNativeSessionRef,
};
use garcon_js::OptionalNullable;
use garcon_stores::api_providers::endpoint_resolver::ModelSelectionInput;

use crate::{
    agent_registry::AgentRegistry,
    command_project_path::resolve_updated_project_path,
    command_support::validation,
    command_validation_error::CommandValidationError,
    control_state::StoredQueueEntryStatus,
    execution_errors::execution_domain_error,
    permission_review::{from_chat, require_review},
    project_path_update_transaction::{
        ProjectPathTransaction, run_project_path_update_transaction, unknown,
    },
    session_settings_service::{
        AgentSessionSettingsService, SelectionChange, selection_confirmation,
    },
    session_types::PrepareProjectPathUpdateRequest,
    types::ExecutionOperationResult,
};
use garcon_remote_client::executor_manager::ExecutorManager;

use super::SessionCommands;

struct ProjectSource<'a> {
    chat: &'a ChatRegistryEntry,
    owner: ChatOwnership,
    integration: Rc<AgentIntegration>,
    scope: AgentResourceScope,
}

struct ProjectPathServices {
    agents: Rc<AgentRegistry>,
    executors: Rc<ExecutorManager>,
    settings: Option<Rc<AgentSessionSettingsService>>,
}

impl SessionCommands {
    pub async fn update_browser_project_path(
        self: &Rc<Self>,
        input: ProjectPathPatchRequest,
        agents: Rc<AgentRegistry>,
        executors: Rc<ExecutorManager>,
        settings: Rc<AgentSessionSettingsService>,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        self.move_project(
            input,
            ProjectPathServices {
                agents,
                executors,
                settings: Some(settings),
            },
        )
        .await
    }

    pub async fn update_project_path(
        self: &Rc<Self>,
        input: ProjectPathPatchRequest,
        agents: Rc<AgentRegistry>,
        executors: Rc<ExecutorManager>,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        self.move_project(
            input,
            ProjectPathServices {
                agents,
                executors,
                settings: None,
            },
        )
        .await
    }

    async fn move_project(
        self: &Rc<Self>,
        input: ProjectPathPatchRequest,
        services: ProjectPathServices,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        self.assert_no_pending_handoff(input.chat_id.as_str())?;
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |_| async move {
                owner.update_project_path_locked(input, &services).await
            })
            .await
    }

    async fn update_project_path_locked(
        &self,
        input: ProjectPathPatchRequest,
        services: &ProjectPathServices,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        let chat_id = input.chat_id;
        self.assert_no_pending_handoff(chat_id.as_str())?;
        let chat = self
            .support
            .chats
            .get_chat(&chat_id)
            .ok_or_else(missing_chat)?;
        let chats = &self.support.chats;
        let executor = chat.executor_id.as_deref();
        let pending = chats.pending_project_move(&chat_id);
        if effective_executor_id(executor) != input.expected_executor_id
            || chat.agent_ownership_epoch != input.expected_agent_ownership_epoch
            || (pending.is_none() && chat.project_path != input.expected_project_path)
        {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The chat target changed. Close and reopen the folder picker before changing its path.",
                409,
            ).into());
        }
        let incarnation = chats.chat_incarnation(&chat_id);
        let integration = self.project_integration(&chat)?;
        let scope = integration.producers.scope()?;
        let original_owner = chats.chat_ownership(&chat_id, &input.expected_executor_id);
        let next_path = resolve_updated_project_path(&input.project_path, |path| {
            services.executors.inspect_project(path, executor, None)
        })
        .await?;
        self.assert_no_pending_handoff(&chat_id)?;
        if chats.chat_incarnation(&chat_id) != incarnation
            || (pending.is_none()
                && chats.chat_ownership(&chat_id, &input.expected_executor_id) != original_owner)
            || !chats
                .get_chat(&chat_id)
                .is_some_and(|current| same_binding(&current, &chat))
        {
            return Err(unknown("Project path changed during inspection").into());
        }
        let retry = if let Some(receipt) = pending {
            Some(
                chats
                    .reconcile_project_receipt(
                        &chat_id,
                        receipt,
                        &input.expected_project_path,
                        &next_path,
                        input.permission_confirmation.as_deref(),
                    )
                    .await,
            )
        } else {
            None
        };
        match retry {
            Some(ProjectMoveRetry::CleanupUnknown) => {
                return Err(unknown("Project path saved but cleanup unconfirmed").into());
            }
            Some(ProjectMoveRetry::Unconfirmed) => {
                return Err(unknown("Project path durability or publication unconfirmed").into());
            }
            _ => {}
        }
        if retry == Some(ProjectMoveRetry::Stale) {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The chat project changed. Refresh before continuing.",
                409,
            )
            .into());
        }
        if retry.is_none()
            && !matches!(
                chats.reconcile_unknown_durability(&chat_id).await,
                garcon_chats::store::ReconciledDurability::Confirmed
            )
        {
            return Err(unknown("Project path ownership unconfirmed before preparation").into());
        }
        self.assert_no_pending_handoff(&chat_id)?;
        if chats.chat_incarnation(&chat_id) != incarnation
            || !chats
                .get_chat(&chat_id)
                .is_some_and(|current| same_binding(&current, &chat))
        {
            return Err(unknown("Project path binding changed during reconciliation").into());
        }
        services
            .agents
            .settings_recovery()
            .assert_registry_current(&chat_id, &self.support.chats)?;
        let source = ProjectSource {
            chat: &chat,
            owner: self
                .support
                .chats
                .chat_ownership(&chat_id, &input.expected_executor_id)
                .ok_or_else(|| unknown("Project path ownership unconfirmed before preparation"))?,
            scope,
            integration,
        };
        if retry.is_none()
            && !self
                .directory
                .get(&chat.agent_id, executor)
                .is_some_and(|live| {
                    Rc::ptr_eq(&source.integration, &live)
                        && live
                            .producers
                            .scope()
                            .is_ok_and(|scope| scope == source.scope)
                })
            || (retry.is_some() && next_path != chat.project_path)
        {
            return Err(unknown("Project path changed during inspection").into());
        }
        if next_path == chat.project_path {
            if retry.is_none()
                && let Some(supplied) = input.permission_confirmation.as_deref()
            {
                self.review_project_path(&chat_id, &chat, &next_path, Some(supplied))?;
            }
            return Ok(ProjectPathPatchResponse {
                success: true,
                chat_id,
                project_path: chat.project_path.clone(),
                effective_project_key: next_path,
                previous_project_path: input.expected_project_path,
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
            .relocate_project(
                chat_id,
                source,
                services,
                next_path,
                input.permission_confirmation.as_deref(),
            )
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

    fn project_integration(
        &self,
        chat: &ChatRegistryEntry,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        let executor = chat.executor_id.as_deref();
        self.directory.require_ready(executor)?;
        self.directory
            .get(&chat.agent_id, executor)
            .filter(|integration| integration.descriptor.supports_project_path_update)
            .ok_or_else(|| {
                validation(
                    ErrorCode::PROJECT_PATH_UPDATE_UNSUPPORTED,
                    format!(
                        "Project path updates are not supported for agent: {}",
                        chat.agent_id
                    ),
                    422,
                )
                .into()
            })
    }

    fn review_project_path(
        &self,
        chat_id: &str,
        chat: &ChatRegistryEntry,
        next_path: &str,
        supplied: Option<&PermissionConfirmation>,
    ) -> ExecutionOperationResult<PermissionConfirmation> {
        let integration = self.project_integration(chat)?;
        let confirmation = if let Some(saved) = stored_project_move(
            chat_id,
            &chat.agent_ownership_epoch,
            from_chat(chat, None),
            next_path,
            supplied,
            |id| self.endpoints.stored_provider_revision(id),
        ) {
            saved
        } else {
            let selection = self.endpoints.resolve_selection(ModelSelectionInput {
                executor_id: chat.executor_id.as_deref(),
                agent_id: Some(&chat.agent_id),
                model: &chat.model,
                api_provider_id: chat.api_provider_id.as_deref(),
                model_endpoint_id: chat.model_endpoint_id.as_deref(),
            })?;
            selection_confirmation(
                chat_id,
                chat,
                &selection,
                &selection,
                chat.permission_mode,
                SelectionChange::Project(next_path),
            )
        };
        review_project_permission(
            confirmation,
            &integration.descriptor.supported_permission_modes,
            supplied,
        )
    }

    async fn relocate_project(
        &self,
        chat_id: ChatId,
        source: ProjectSource<'_>,
        services: &ProjectPathServices,
        next_path: String,
        supplied: Option<&PermissionConfirmation>,
    ) -> ExecutionOperationResult<ProjectPathPatchResponse> {
        let chat = source.chat;
        let agents = services.agents.as_ref();
        let chats = &self.support.chats;
        let executor_id = effective_executor_id(chat.executor_id.as_deref());
        let owns_chat =
            || chats.chat_ownership(&chat_id, &executor_id).as_ref() == Some(&source.owner);
        let owns_binding = |expected: &ChatRegistryEntry| {
            owns_chat()
                && chats
                    .get_chat(&chat_id)
                    .is_some_and(|current| same_binding(&current, expected))
        };
        let same_integration = || {
            self.directory
                .get(&chat.agent_id, chat.executor_id.as_deref())
                .is_some_and(|integration| {
                    Rc::ptr_eq(&source.integration, &integration)
                        && integration
                            .producers
                            .scope()
                            .is_ok_and(|scope| scope == source.scope)
                })
        };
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
        let active = chats.get_chat(&chat_id).ok_or_else(missing_chat)?;
        if !owns_chat()
            || !same_integration()
            || active.agent_ownership_epoch != chat.agent_ownership_epoch
            || from_chat(&active, None) != from_chat(chat, None)
        {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The chat changed before the project move. Refresh before continuing.",
                409,
            )
            .into());
        }
        let chat = &active;
        let native = self
            .native_session_for_path_update(&chat_id, chat, agents)
            .await?;
        if !owns_binding(chat) || !same_integration() {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Project path source changed before preparation",
                409,
            )
            .into());
        }
        let approved = self.review_project_path(&chat_id, chat, &next_path, supplied)?;
        let permission_mode = (approved.target.permission_mode != chat.permission_mode)
            .then_some(approved.target.permission_mode);
        let logger = create_logger("commands:sessions");
        let event = ChatProjectPathUpdatedPayload {
            chat_id: chat_id.to_string(),
            project_path: next_path.clone(),
            effective_project_key: next_path,
            previous_project_path: chat.project_path.clone(),
        };
        let incarnation = chats.chat_incarnation(&chat_id).ok_or_else(missing_chat)?;
        let prepared = std::cell::Cell::new(false);
        let confirmation = |ledger| {
            let mut confirmation = self.project_confirmation(&chat_id, &source, services, ledger);
            confirmation.review = supplied.cloned();
            confirmation.prepared = prepared.get();
            confirmation
        };
        let notify_settings = services
            .settings
            .as_ref()
            .filter(|_| permission_mode.is_some())
            .map(|settings| {
                let settings = Rc::downgrade(settings);
                Rc::new(move |id: &str| {
                    settings
                        .upgrade()
                        .ok_or("Project path settings unavailable")?
                        .notify_committed(id)
                }) as ProjectSettingsNotification
            });
        let mut installed = false;
        let mut notification = Ok(());
        let result = run_project_path_update_transaction(
            ProjectPathTransaction {
                chat_id: &chat_id,
                agent_id: &chat.agent_id,
                fallback_native_session: if native == chat.native_session {
                    OptionalNullable::ABSENT
                } else {
                    native.clone().into()
                },
                logger: &logger,
            },
            agents.prepare_project_path_update(
                &self.support.chats,
                &chat.agent_id,
                &source.scope,
                PrepareProjectPathUpdateRequest {
                    chat_id: chat_id.clone(),
                    agent_session_id: chat.agent_session_id.clone(),
                    previous_project_path: chat.project_path.clone(),
                    next_project_path: event.project_path.clone(),
                    native_session: native,
                },
            ).inspect_ok(|handle| prepared.set(handle.is_some())),
            async |native| {
                if !owns_binding(chat) || !same_integration() {
                    return WriteOutcome::Replaced { written: None, installed: false, error: None };
                }
                match self.review_project_path(&chat_id, chat, &event.project_path, supplied) {
                    Ok(review) if review == approved => {}
                    _ => {
                        return WriteOutcome::Rejected(RegistryError::Domain(DomainError::new(
                            ErrorCode::STALE_CHAT_OWNERSHIP,
                            "The provider changed during the project move. Refresh before continuing.",
                            409,
                            true,
                        )));
                    }
                }
                let confirmation = confirmation(
                    (!native.is_absent()).then(|| key.clone()));
                let outcome = chats
                    .update_project_path_with_notifications(
                        &chat_id,
                        ChatRegistryProjectPathUpdate {
                            path: event.clone(),
                            native_session: native,
                        },
                        permission_mode,
                        Some(confirmation),
                        notify_settings.clone(),
                    )
                    .await;
                installed = matches!(&outcome, WriteOutcome::Installed { .. } | WriteOutcome::Replaced { installed: true, .. });
                match outcome {
                    WriteOutcome::Rejected(error) if !owns_binding(chat) || !same_integration() => {
                        WriteOutcome::Replaced { written: None, installed: false, error: Some(error) }
                    }
                    outcome => outcome,
                }
            },
            |updated, publish_session| {
                let entry = &updated.entry;
                if let Some(notify) = &notify_settings
                    && (!publish_session || chats.pending_project_move(&chat_id).is_some())
                {
                    notification = notify(&chat_id);
                    if let Err(error) = &notification {
                        logger.warn(&format!("Project path saved but settings notification failed ({chat_id}): {error}"));
                    }
                }
                if publish_session {
                    chats.publish_project_session(&source.owner, updated, &confirmation(Some(key.clone())))?;
                }
                if !owns_binding(entry) || ((prepared.get() || publish_session) && !same_integration()) {
                    return Err("Project path owner changed during session publication".into());
                }
                Ok(())
            },
        )
        .await;
        if installed {
            let check_binding = || -> ExecutionOperationResult<()> {
                if chats.chat_incarnation(&chat_id).as_ref() == Some(&incarnation)
                    && chats.get_chat(&chat_id).is_some_and(|current| {
                        current.agent_ownership_epoch == chat.agent_ownership_epoch
                            && current.agent_id == chat.agent_id
                            && current.agent_session_id == chat.agent_session_id
                            && effective_executor_id(current.executor_id.as_deref()) == executor_id
                            && current.project_path == event.project_path
                    })
                {
                    return Ok(());
                }
                Err(unknown("Project path owner changed before pending input cleanup").into())
            };
            if let Err(error) = self
                .queue
                .discard_pending_chat_input(&chat_id, &check_binding)
                .await
            {
                logger.warn(&format!(
                    "Project path saved but pending input cleanup failed ({chat_id}): {error}"
                ));
                if result.is_ok() {
                    return Err(
                        unknown("Project path saved but pending input cleanup failed")
                            .with_cause(error)
                            .into(),
                    );
                }
            }
        }
        let updated = result?;
        notification?;
        Ok(ProjectPathPatchResponse {
            success: true,
            chat_id,
            project_path: updated.entry.project_path,
            effective_project_key: event.effective_project_key,
            previous_project_path: event.previous_project_path,
        })
    }

    fn project_confirmation(
        &self,
        chat_id: &ChatId,
        source: &ProjectSource<'_>,
        services: &ProjectPathServices,
        key: Option<garcon_ledger::store::LedgerKey>,
    ) -> ProjectPathConfirmation {
        let directory = Rc::downgrade(&self.directory);
        let original = Rc::downgrade(&source.integration);
        let scope = source.scope.clone();
        let registry = Rc::downgrade(&services.agents);
        let id = chat_id.clone();
        let publish_session = key.is_some();
        let publication = key.map(|key| (Rc::downgrade(&self.transcripts), key));
        ProjectPathConfirmation {
            review: None,
            prepared: false,
            ledger: publication,
            check_worker: Rc::new(move |entry| {
                let integration = directory
                    .upgrade()
                    .and_then(|directory| {
                        directory.get(&entry.agent_id, entry.executor_id.as_deref())
                    })
                    .ok_or("Project path integration replaced before confirmation")?;
                check_project_worker(
                    &scope,
                    &integration.producers.scope()?,
                    original.ptr_eq(&Rc::downgrade(&integration)),
                )
            }),
            publish: Rc::new(move |entry| {
                if publish_session {
                    let agents = registry
                        .upgrade()
                        .ok_or("Project path registry unavailable")?;
                    publish_native_session(&agents, &id, entry)?;
                }
                Ok(())
            }),
        }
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

fn check_project_worker(
    original: &AgentResourceScope,
    current: &AgentResourceScope,
    same_client: bool,
) -> garcon_interface::resources::ExecutorResult<()> {
    if original == current && same_client {
        return Ok(());
    }
    if original.executor_id.is_empty()
        || original.integration_id.is_empty()
        || original.executor_id != current.executor_id
        || original.integration_id != current.integration_id
        || original.instance_id.is_empty()
        || current.instance_id.is_empty()
    {
        return Err("Project path worker identity unconfirmed".into());
    }
    if original.instance_id != current.instance_id {
        return Err(ProjectWorkerReplaced.into());
    }
    Ok(())
}

fn publish_native_session(
    agents: &AgentRegistry,
    chat_id: &str,
    entry: &ChatRegistryEntry,
) -> ExecutionOperationResult<()> {
    if let Some(session) = entry
        .agent_session_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        agents.publish_session_fact(
            chat_id,
            AgentEstablishedSession {
                agent_session_id: session.into(),
                native_session: entry.native_session.clone(),
                native_seed_receipt: entry.native_seed_receipt.clone(),
            },
        )?;
    }
    Ok(())
}

fn same_binding(current: &ChatRegistryEntry, expected: &ChatRegistryEntry) -> bool {
    current.agent_ownership_epoch == expected.agent_ownership_epoch
        && current.agent_session_id == expected.agent_session_id
        && current.native_session == expected.native_session
        && current.native_seed_receipt == expected.native_seed_receipt
        && from_chat(current, None) == from_chat(expected, None)
}

fn stored_project_move(
    chat_id: &str,
    epoch: &str,
    mut source: PermissionDestination,
    next_path: &str,
    supplied: Option<&PermissionConfirmation>,
    revision: impl FnOnce(&str) -> Option<i64>,
) -> Option<PermissionConfirmation> {
    if source.permission_mode.is_bypass() || supplied.is_some() {
        return None;
    }
    source.provider_revision = source.api_provider_id.as_deref().and_then(revision);
    let mut target = source.clone();
    target.project_path = next_path.into();
    Some(PermissionConfirmation {
        operation: PermissionOperation::Project,
        chat_id: chat_id.into(),
        request_id: None,
        agent_ownership_epoch: epoch.into(),
        source,
        target,
    })
}

fn review_project_permission(
    mut confirmation: PermissionConfirmation,
    modes: &[PermissionMode],
    supplied: Option<&PermissionConfirmation>,
) -> ExecutionOperationResult<PermissionConfirmation> {
    if confirmation.source.permission_mode == PermissionMode::Plan
        && confirmation.target.permission_mode == PermissionMode::Plan
        && supplied.is_none()
    {
        return Ok(confirmation);
    }
    if let Some(choice) = supplied
        && confirmation.source.project_path != confirmation.target.project_path
        && confirmation.source.permission_mode.is_bypass()
        && !choice.target.permission_mode.is_bypass()
    {
        confirmation.target.permission_mode = choice.target.permission_mode;
    }
    require_review(confirmation.clone(), modes, supplied)?;
    Ok(confirmation)
}

fn missing_chat() -> CommandValidationError {
    validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
}

fn chat_not_idle(message: &str) -> CommandValidationError {
    CommandValidationError::new(ErrorCode::CHAT_NOT_IDLE, message, 409, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use PermissionMode::{AcceptEdits, BypassPermissions, Default, ManualBypass, Plan};
    use garcon_interface::domain_error::DomainError;

    #[test]
    fn recreated_project_client_requires_proven_worker_identity() {
        let original = AgentResourceScope {
            executor_id: "remote".into(),
            integration_id: "agent".into(),
            instance_id: "worker".into(),
        };
        check_project_worker(&original, &original, false).unwrap();
        let mut current = original.clone();
        current.instance_id.clear();
        check_project_worker(&current, &current, true).unwrap();
        let replaced = |source: &AgentResourceScope, live: &AgentResourceScope| {
            check_project_worker(source, live, false)
                .unwrap_err()
                .is::<ProjectWorkerReplaced>()
        };
        assert!(!replaced(&current, &current));
        assert!(!replaced(&original, &current));
        assert!(!replaced(&current, &original));
        current.instance_id = "replacement".into();
        assert!(replaced(&original, &current));
        current.executor_id = "other".into();
        assert!(!replaced(&original, &current));
        current.executor_id.clone_from(&original.executor_id);
        current.integration_id = "other".into();
        assert!(!replaced(&original, &current));
    }

    fn project_move(mode: PermissionMode) -> PermissionConfirmation {
        let source = PermissionDestination {
            agent_id: "agent".into(),
            executor_id: "remote".into(),
            project_path: "/source".into(),
            model: "model".into(),
            api_provider_id: Some("provider".into()),
            model_endpoint_id: Some("endpoint".into()),
            model_protocol: None,
            provider_revision: Some(2),
            permission_mode: mode,
        };
        PermissionConfirmation {
            operation: PermissionOperation::Project,
            chat_id: "chat".into(),
            request_id: None,
            agent_ownership_epoch: "epoch".into(),
            target: PermissionDestination {
                project_path: "/resolved".into(),
                ..source.clone()
            },
            source,
        }
    }

    #[test]
    fn ordinary_moves_preserve_unavailable_routes_and_pin_known_revisions() {
        for mode in [Default, AcceptEdits, Plan] {
            for revision in [None, Some(7)] {
                let mut expected = project_move(mode);
                expected.source.provider_revision = revision;
                expected.target.provider_revision = revision;
                let mut source = expected.source.clone();
                source.provider_revision = None;
                let saved = stored_project_move("chat", "epoch", source, "/resolved", None, |id| {
                    assert_eq!(id, "provider");
                    revision
                })
                .unwrap();
                assert_eq!(
                    review_project_permission(saved, &[Default, AcceptEdits], None).unwrap(),
                    expected
                );
            }
        }
    }

    #[test]
    fn bypass_and_supplied_evidence_always_require_live_project_resolution() {
        for mode in [ManualBypass, BypassPermissions] {
            let source = project_move(mode).source;
            assert!(
                stored_project_move("chat", "epoch", source, "/resolved", None, |_| None).is_none()
            );
        }
        let supplied = project_move(Default);
        assert!(
            stored_project_move(
                "chat",
                "epoch",
                supplied.source.clone(),
                "/resolved",
                Some(&supplied),
                |_| None
            )
            .is_none()
        );
    }

    #[test]
    fn moving_a_saved_plan_preserves_it_without_granting_plan_execution() {
        let proposed = project_move(Plan);
        let approved = review_project_permission(proposed.clone(), &[Default], None).unwrap();
        assert_eq!(approved, proposed);
        review_project_permission(proposed.clone(), &[Default], None).unwrap();
        let mut revised = proposed;
        revised.target.provider_revision = Some(3);
        assert!(review_project_permission(revised, &[Default], Some(&approved)).is_err());
    }

    #[test]
    fn only_supported_non_bypass_corrections_can_change_mode_on_a_bypass_move() {
        let modes = [ManualBypass, BypassPermissions, Default, AcceptEdits, Plan];
        for before in modes {
            let proposed = project_move(before);
            for after in modes {
                let mut choice = proposed.clone();
                choice.target.permission_mode = after;
                let result = review_project_permission(proposed.clone(), &modes, Some(&choice));
                if before == after || (before.is_bypass() && !after.is_bypass()) {
                    assert_eq!(result.unwrap(), choice);
                } else {
                    assert!(result.is_err());
                }
            }
        }
        let proposed = project_move(ManualBypass);
        let mut choice = proposed.clone();
        choice.target.permission_mode = Plan;
        let error =
            review_project_permission(proposed, &[ManualBypass], Some(&choice)).unwrap_err();
        assert_eq!(
            error.downcast_ref::<DomainError>().unwrap().code,
            ErrorCode::VALIDATION_FAILED
        );
    }

    #[test]
    fn project_correction_is_bound_to_the_source_and_rechecked_after_preparation() {
        let modes = [ManualBypass, Default];
        let proposed = project_move(ManualBypass);
        let mut choice = proposed.clone();
        choice.target.permission_mode = Default;
        let approved = review_project_permission(proposed.clone(), &modes, Some(&choice)).unwrap();
        let mut changed = proposed.clone();
        changed.source.permission_mode = Default;
        let mut revised = proposed.clone();
        revised.source.provider_revision = Some(3);
        revised.target.provider_revision = Some(3);
        let mut redirected = proposed.clone();
        redirected.target.project_path = "/other".into();
        let mut unchanged = proposed;
        unchanged
            .target
            .project_path
            .clone_from(&unchanged.source.project_path);
        for current in [changed, revised, redirected, unchanged] {
            let error = review_project_permission(current, &modes, Some(&approved)).unwrap_err();
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::STALE_CHAT_OWNERSHIP
            );
        }
    }
}
