mod delegated;
#[cfg(test)]
mod tests;
pub use delegated::{ApprovedScriptStart, DelegatedStartCommands};

use std::{cell::Cell, rc::Rc};

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::log::Logger;
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    chat_list_projector::ProjectedChatListEntry,
    metadata_store::MetadataIndex,
    preambles::boundary::{LifecyclePreambleBoundaryKind, create_preamble_boundary_binding},
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_command_contracts::{
        ChatStartOrigin, ClientChatStartOrigin, CommandRoutingOverrides, CommandStatus,
        StartChatCommandRequest, records_startup_preferences,
    },
    chat_id::ChatId,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::{ErrorCode, registered_error_code},
    execution_defaults::is_thinking_mode_supported,
    executors::{ExecutorId, effective_executor_id, parse_executor_id},
    preambles::{ChatPreambleSelection, PreambleId},
    scheduled_prompts::normalize_scheduled_chat_title,
    script_permissions::ScriptPermissions,
    trimmed_string::NonEmptyTrimmedString,
    user_message_presentation::UserMessagePresentation,
    ws_requests::AgentCommandImage,
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::WorkflowInputJson,
};
use garcon_js::{OptionalNullable, json::Opaque, trim};
use garcon_ledger::{
    service::TranscriptLedgerService,
    store::{LedgerAdmissionError, LedgerKey, ProspectiveLedger, TranscriptLedgerStore},
};
use garcon_stores::{preambles::matching::NewChatPreambleContext, settings::SettingsStore};
use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::managed_operation::{ManagedAttemptFence, ManagedChatStart, ManagedStartKind};
use crate::{
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    catalog_service::AgentCatalogService,
    chat_command_settlement::ChatCommandSettlement,
    command_chat_projection::CommandChatProjection,
    command_ledger::{
        CommandLedger, CommandLedgerChange, CommandLedgerRecord, CommandLedgerStatus,
        LedgerAcceptInput, PRE_SCHEDULE_FAILURE_ERROR_CODE, command_ledger_key,
        command_payload_hash,
    },
    command_project_path::{
        ManagedProjectInspector, resolve_start_project_path, resolves_to_approved_project,
    },
    command_support::{
        CommandSupport, accepted_record, assert_content, idempotency_conflict, validation,
    },
    command_validation_error::CommandValidationError,
    interactive_read::read_before,
    preamble_selection::StoredPreambleSelection,
    runtime_router::RegisteredTurnRunner,
    session_settings_service::{AgentConfigurationInput, AgentSessionSettingsService},
    session_types::{RunAgentTurnOptions, StartSessionOptions},
    title_generator::TitleGenerator,
    turn_identity::TurnCommandType,
    types::{
        AcceptedDirectInput, AcceptedExecutionCommand, ChatExecutionCommands,
        DirectInputPreparation, DirectInputPreparationContext, DirectInputPreparationOperation,
        ExecutionOperationResult,
    },
};
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};

#[derive(Clone)]
pub struct ChatStartInput {
    pub origin: ChatStartOrigin,
    pub title: Option<String>,
    pub client_request_id: String,
    pub client_message_id: String,
    pub chat_id: ChatId,
    pub parent_chat_id: Option<ChatId>,
    pub agent_id: String,
    pub project_path: String,
    pub executor_id: Option<ExecutorId>,
    pub model: String,
    pub routing: CommandRoutingOverrides,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub agent_settings: Option<AgentSettingsEnvelope>,
    pub command: String,
    pub images: Option<Vec<AgentCommandImage>>,
    pub tags: Vec<String>,
    pub user_message_presentation: Option<UserMessagePresentation>,
    pub ordered_preamble_ids: Option<Vec<PreambleId>>,
}

impl From<StartChatCommandRequest> for ChatStartInput {
    fn from(request: StartChatCommandRequest) -> Self {
        Self {
            origin: match request.origin {
                ClientChatStartOrigin::Cli => ChatStartOrigin::Cli,
                ClientChatStartOrigin::Interactive => ChatStartOrigin::Interactive,
            },
            title: None,
            client_request_id: request.client_request_id,
            client_message_id: request.client_message_id,
            chat_id: request.chat_id,
            parent_chat_id: request.parent_chat_id,
            agent_id: request.agent_id,
            project_path: request.project_path,
            executor_id: request.executor_id.as_option().cloned(),
            model: request.model,
            routing: request.routing,
            permission_mode: request.permission_mode,
            thinking_mode: request.thinking_mode,
            agent_settings: Some(request.agent_settings),
            command: request.command,
            images: request.images,
            tags: request.tags,
            user_message_presentation: request.user_message_presentation,
            ordered_preamble_ids: request.ordered_preamble_ids,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartChatResponse {
    pub success: bool,
    pub command_type: String,
    pub client_request_id: String,
    pub chat_id: ChatId,
    pub turn_id: String,
    pub status: CommandStatus,
    pub accepted_at: String,
    pub chat: Option<ProjectedChatListEntry>,
}

pub type RemoveFailedStart =
    dyn Fn(ChatId) -> LocalBoxFuture<'static, ExecutionOperationResult<()>>;

pub struct StartCommands {
    pub support: CommandSupport,
    pub queue: Rc<dyn ChatExecutionCommands>,
    pub ledger: Rc<CommandLedger>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub transcript_store: Rc<TranscriptLedgerStore>,
    pub transcript_service: Rc<TranscriptLedgerService>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub projector: Rc<CommandChatProjection>,
    pub remove_failed_start: Rc<RemoveFailedStart>,
    pub manager: Rc<ExecutorManager>,
    pub directory: Rc<AgentDirectory>,
    pub catalog: Rc<AgentCatalogService>,
    pub session_settings: Rc<AgentSessionSettingsService>,
    pub runner: Rc<RegisteredTurnRunner>,
    pub preambles: Rc<StoredPreambleSelection>,
    pub title_generator: Rc<TitleGenerator>,
    pub title_shutdown: CancellationToken,
    pub logger: Rc<dyn Logger>,
    pub new_id: Rc<dyn Fn() -> String>,
}

struct NormalizedChatStart {
    input: ChatStartInput,
    agent_settings: AgentSettingsEnvelope,
    executor_id: ExecutorId,
    title: Option<String>,
    project_path: String,
    command: String,
    preamble_selection: ChatPreambleSelection,
    snapshot: Option<delegated::StartSnapshot>,
    workflow_input: Option<WorkflowInputJson>,
    chat_script_permissions: Option<ScriptPermissions>,
}

impl StartCommands {
    pub async fn submit_start(
        self: &Rc<Self>,
        input: ChatStartInput,
    ) -> ExecutionOperationResult<StartChatResponse> {
        self.submit_start_with_authority(input, None).await
    }

    pub async fn submit_start_with_authority(
        self: &Rc<Self>,
        input: ChatStartInput,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<StartChatResponse> {
        self.submit_client_start(input, None, authority).await
    }

    pub async fn submit_browser_start_with_authority(
        self: &Rc<Self>,
        input: ChatStartInput,
        chat_script_permissions: Option<ScriptPermissions>,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<StartChatResponse> {
        self.submit_client_start(input, chat_script_permissions, authority)
            .await
    }

    async fn submit_client_start(
        self: &Rc<Self>,
        input: ChatStartInput,
        chat_script_permissions: Option<ScriptPermissions>,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<StartChatResponse> {
        if input.origin == ChatStartOrigin::AgentCommand {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Delegated starts require a source transcript view",
                400,
            )
            .into());
        }
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                owner
                    .submit_start_locked(input, deadline, None, chat_script_permissions, authority)
                    .await
            })
            .await
    }

    pub async fn submit_managed_start(
        self: &Rc<Self>,
        request: ManagedChatStart,
    ) -> ExecutionOperationResult<StartChatResponse> {
        let ManagedChatStart {
            input,
            turn_id,
            approved_project_path,
            script_profile,
            script_permissions,
            kind,
            fence,
        } = request;
        if input.origin == ChatStartOrigin::AgentCommand || turn_id.is_empty() {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Managed starts require a reserved turn and a browser or scheduled origin",
                400,
            )
            .into());
        }
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                owner
                    .submit_start_locked(
                        input,
                        deadline,
                        Some(ManagedStartAttempt {
                            turn_id,
                            approved_project_path,
                            script_profile,
                            script_permissions,
                            kind,
                            fence,
                        }),
                        None,
                        None,
                    )
                    .await
            })
            .await
    }

    async fn submit_start_locked(
        self: &Rc<Self>,
        input: ChatStartInput,
        deadline: f64,
        managed: Option<ManagedStartAttempt>,
        chat_script_permissions: Option<ScriptPermissions>,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<StartChatResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        let id = input.chat_id.clone();
        if let Some(record) = self
            .replay_start(
                &input,
                None,
                managed.as_ref(),
                chat_script_permissions.as_ref(),
            )
            .await?
        {
            if let Some(check) = &authority {
                check()?;
            }
            if managed
                .as_ref()
                .is_some_and(|managed| record.turn_id.as_ref() != Some(&managed.turn_id))
            {
                return Err(idempotency_conflict().into());
            }
            return self.response(id, record, CommandStatus::Duplicate).await;
        }
        if let Some(managed) = &managed {
            managed.fence.check()?;
        }
        let input = self
            .normalize_start(
                input,
                deadline,
                None,
                managed.as_ref(),
                chat_script_permissions,
            )
            .await?;
        let record = self
            .admit_start(input, deadline, None, managed, authority)
            .await?;
        self.response(id, record, CommandStatus::Accepted).await
    }

    async fn replay_start(
        &self,
        input: &ChatStartInput,
        snapshot: Option<&delegated::StartSnapshot>,
        managed: Option<&ManagedStartAttempt>,
        chat_script_permissions: Option<&ScriptPermissions>,
    ) -> ExecutionOperationResult<Option<CommandLedgerRecord>> {
        let existing = self
            .ledger
            .get_record(&command_ledger_key(
                "chat-start",
                &input.chat_id,
                &input.client_request_id,
            ))
            .await;
        let Some(existing) = existing else {
            return Ok(None);
        };
        let effective = effective_executor_id(input.executor_id.as_deref());
        let title = requested_start_title(input)?;
        if existing.payload_hash
            != command_payload_hash(&start_payload(
                input,
                &effective,
                title.as_deref(),
                snapshot,
                managed,
                chat_script_permissions,
            ))
        {
            return Err(idempotency_conflict().into());
        }
        if existing.public_terminal_at().is_none() {
            if existing.status == CommandLedgerStatus::Failed
                && existing
                    .error_code()
                    .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
            {
                return Ok(None);
            }
            self.support.throw_recorded_execution_failure(&existing)?;
        }
        Ok(Some(existing))
    }

    async fn normalize_start(
        &self,
        input: ChatStartInput,
        deadline: f64,
        snapshot: Option<delegated::StartSnapshot>,
        managed: Option<&ManagedStartAttempt>,
        chat_script_permissions: Option<ScriptPermissions>,
    ) -> ExecutionOperationResult<NormalizedChatStart> {
        let executor_id = effective_executor_id(input.executor_id.as_deref());
        let executor_id = parse_executor_id(&Value::String(executor_id))
            .ok_or_else(|| validation(ErrorCode::VALIDATION_FAILED, "Invalid executor ID", 400))?;
        let executor = Some(executor_id.as_str());
        self.directory.require_ready(executor)?;
        let integration = self
            .directory
            .get(&input.agent_id, executor)
            .ok_or_else(|| {
                validation(
                    ErrorCode::UNSUPPORTED_AGENT,
                    format!("Unsupported agent: {}", input.agent_id),
                    400,
                )
            })?;
        let literal = integration.literal_execution.is_some();
        if let Some(managed) = managed {
            managed.kind.validate_model(&integration, &input.model)?;
        }
        if !is_thinking_mode_supported(
            input.thinking_mode,
            &integration.descriptor.supported_thinking_modes,
        ) {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                format!(
                    "Thinking mode {} is not supported by {}",
                    input.thinking_mode.as_str(),
                    input.agent_id
                ),
                422,
                false,
            )
            .into());
        }
        if let Some(parent) = &input.parent_chat_id
            && !self.support.chats.has_chat(parent)
        {
            return Err(validation(
                ErrorCode::SESSION_NOT_FOUND,
                format!("Parent chat not found: {parent}"),
                404,
            )
            .into());
        }
        let title = requested_start_title(&input)?;
        if let Some(snapshot) = &snapshot {
            snapshot.validate(&self.transcript_store).await?;
        }
        assert_content(&input.command, input.images.as_deref())?;
        assert_attachments_supported(
            &CatalogCapabilities::new(self.directory.clone(), self.catalog.clone()),
            AttachmentSupportInput {
                executor_id: executor,
                agent_id: &input.agent_id,
                model: Some(&input.model),
                api_provider_id: input.routing.api_provider_id.as_deref(),
                model_endpoint_id: input.routing.model_endpoint_id.as_deref(),
                attachments: input.images.as_deref().unwrap_or_default(),
            },
        )?;
        let Some(agent_settings) = input
            .agent_settings
            .as_ref()
            .filter(|settings| settings.owner_id == input.agent_id)
        else {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "agentSettings must be owned by agentId",
                400,
            )
            .into());
        };
        if let Err(error) = self
            .session_settings
            .validate_configuration(
                AgentConfigurationInput {
                    executor_id: Some(executor_id.clone()),
                    agent_id: input.agent_id.clone(),
                    model: input.model.clone(),
                    api_provider_id: input.routing.api_provider_id.as_deref().map(str::to_owned),
                    model_endpoint_id: input
                        .routing
                        .model_endpoint_id
                        .as_deref()
                        .map(str::to_owned),
                    permission_mode: input.permission_mode,
                    thinking_mode: input.thinking_mode,
                    agent_settings: agent_settings.clone(),
                },
                Some(read_before(Some(deadline), None)),
            )
            .await
        {
            if let Some(error) = error.downcast_ref::<AgentIntegrationError>()
                && error.code == AgentIntegrationErrorCode::INVALID_SETTINGS
            {
                return Err(CommandValidationError::new(
                    ErrorCode::VALIDATION_FAILED,
                    &error.message,
                    422,
                    error.retryable,
                )
                .into());
            }
            return Err(error);
        }
        let project_path = resolve_start_project_path(&input.project_path, |path| {
            self.manager
                .inspect_project(path, executor, Some(read_before(Some(deadline), None)))
        })
        .await?;
        if managed.is_some_and(|managed| managed.approved_project_path != project_path) {
            return Err(approved_start_project_changed().into());
        }
        let preamble_selection = if literal {
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            }
        } else {
            let mut resolved = input.ordered_preamble_ids.clone();
            if matches!(
                input.origin,
                ChatStartOrigin::Interactive | ChatStartOrigin::Cli
            ) {
                for reference in resolved.iter_mut().flatten() {
                    *reference = self
                        .preambles
                        .store
                        .resolve_selection(reference)
                        .map_err(selection_error)?;
                }
            }
            let ids = resolved.as_deref();
            let retained = if input.origin == ChatStartOrigin::Scheduled {
                ids.unwrap_or_default()
            } else {
                &[]
            };
            self.preambles.new_chat(
                &NewChatPreambleContext {
                    executor_id: executor,
                    canonical_project_path: &project_path,
                    agent_id: &input.agent_id,
                    tags: &input.tags,
                },
                &input.chat_id,
                ids,
                retained,
            )?
        };
        let command = if literal {
            input.command.clone()
        } else {
            trim(&input.command).to_owned()
        };
        Ok(NormalizedChatStart {
            agent_settings: agent_settings.clone(),
            input,
            executor_id,
            title,
            project_path,
            command,
            preamble_selection,
            snapshot,
            workflow_input: match managed.map(|attempt| &attempt.kind) {
                Some(ManagedStartKind::Shell(input)) => Some(input.clone()),
                _ => None,
            },
            chat_script_permissions,
        })
    }

    async fn admit_start(
        self: &Rc<Self>,
        start: NormalizedChatStart,
        deadline: f64,
        delegated: Option<delegated::DelegatedLaunch>,
        managed: Option<ManagedStartAttempt>,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<CommandLedgerRecord> {
        let input = &start.input;
        let chat_id = &input.chat_id;
        if self.ownership.has_pending(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        if !self.support.chats.can_register_chat(
            chat_id,
            managed.as_ref().and_then(|attempt| attempt.fence.child()),
        ) {
            return Err(validation(
                ErrorCode::CHAT_ID_COLLISION,
                format!("Session already exists: {chat_id}"),
                409,
            )
            .into());
        }
        let target = self
            .transcript_store
            .reserve_prospective_chat(chat_id)
            .await?;
        if start.snapshot.is_some() {
            assert_snapshot_target_empty(&self.transcript_store, target.key()).await?;
        } else {
            assert_plain_target_absent(&self.transcript_store, target.key()).await?;
        }
        if let Some(check) = &authority {
            check()?;
        }
        let turn_id = managed
            .as_ref()
            .map_or_else(|| (self.new_id)(), |attempt| attempt.turn_id.clone());
        let (record, duplicate) = accepted_record(
            self.ledger
                .accept(&LedgerAcceptInput {
                    command_type: "chat-start".into(),
                    chat_id: chat_id.to_string(),
                    client_request_id: input.client_request_id.clone(),
                    turn_id: Some(turn_id.clone()),
                    entry_id: None,
                    payload: start_payload(
                        input,
                        &start.executor_id,
                        start.title.as_deref(),
                        start.snapshot.as_ref(),
                        managed.as_ref(),
                        start.chat_script_permissions.as_ref(),
                    ),
                })
                .await?,
        )?;
        if duplicate {
            return Ok(record);
        }
        let mut entry = NewChatRegistryEntry::new(
            chat_id.clone(),
            input.agent_id.clone(),
            input.model.clone(),
            start.project_path.clone(),
            start.preamble_selection,
        );
        entry.entry.executor_id = OptionalNullable::some(start.executor_id.clone());
        entry.entry.tags = input.tags.clone();
        apply_start_routing(&mut entry, &input.routing);
        apply_chat_script_permissions(&mut entry, start.chat_script_permissions.as_ref());
        entry.entry.permission_mode = input.permission_mode;
        if let Some(attempt) = &managed {
            entry.entry.script_permissions = attempt.script_permissions.clone().unwrap_or_default();
        } else if input.origin == ChatStartOrigin::Scheduled {
            entry.entry.script_permissions =
                garcon_contract::script_permissions::ScriptPermissions::OFF;
        } else if let Some(launch) = &delegated {
            entry.entry.script_permissions = launch.script_permissions.clone();
            if launch.scripted {
                entry.entry.script_launch = Some(garcon_chats::registry_contracts::ScriptLaunch {
                    parent_chat_id: input
                        .parent_chat_id
                        .clone()
                        .ok_or("Missing script parent")?,
                    reference: launch.reference.clone(),
                    turn_id: turn_id.clone(),
                });
            }
        }
        entry.entry.thinking_mode = input.thinking_mode;
        entry
            .entry
            .agent_settings_by_id
            .insert(input.agent_id.clone(), start.agent_settings.clone());
        entry.entry.parent_chat_id = input.parent_chat_id.clone();
        entry.entry.lineage = start
            .snapshot
            .as_ref()
            .map(delegated::StartSnapshot::lineage);
        let images = input.images.clone().filter(|images| !images.is_empty());
        let delegated_start = delegated.is_some();
        let mut start_options = StartSessionOptions {
            on_context_preparation: None,
            images: images.clone(),
            model: None,
            permission_mode: None,
            thinking_mode: None,
            agent_settings: Some(start.agent_settings.clone()),
            project_path: Some(start.project_path.clone()),
            client_request_id: Some(input.client_request_id.clone()),
            client_message_id: Some(input.client_message_id.clone()),
            turn_id: Some(turn_id.clone()),
            command_type: Some(TurnCommandType::ChatStart),
            execution_admission: None,
            api_provider_id: OptionalNullable::ABSENT,
            model_endpoint_id: OptionalNullable::ABSENT,
            dispatch_deadline: (!delegated_start).then_some(deadline),
            workflow_input: start.workflow_input.clone(),
            approved_endpoint: managed
                .as_ref()
                .and_then(|attempt| attempt.fence.approved_endpoint())
                .cloned(),
            managed_script_origin: managed.is_some() || input.origin == ChatStartOrigin::Scheduled,
            script_control_guard: delegated.as_ref().and_then(|launch| launch.guard.clone()),
            script_profile: if let Some(attempt) = &managed {
                attempt.script_profile
            } else if input.origin == ChatStartOrigin::Interactive {
                garcon_contract::script_permissions::ScriptTurnProfile::Interactive
            } else {
                garcon_contract::script_permissions::ScriptTurnProfile::Unattended
            },
        };
        let signal = delegated.as_ref().map(|launch| launch.signal.clone());
        let script_guard = start_options.script_control_guard.clone();
        let (fence, project_check) = match managed {
            Some(attempt) => (
                Some(attempt.fence),
                Some(ManagedStartProjectCheck {
                    inspector: self.manager.clone(),
                    requested: input.project_path.clone(),
                    deadline,
                }),
            ),
            None => (None, None),
        };
        let preparation = Rc::new(StartPreparation {
            chats: self.support.chats.clone(),
            remove_failed_start: self.remove_failed_start.clone(),
            settings: self.settings.clone(),
            metadata: self.metadata.clone(),
            transcript_store: self.transcript_store.clone(),
            transcript_service: self.transcript_service.clone(),
            logger: self.logger.clone(),
            new_id: self.new_id.clone(),
            entry,
            title: start.title.clone(),
            origin: input.origin,
            command: start.command.clone(),
            snapshot: start.snapshot,
            target,
            signal,
            script_guard,
            fence,
            project_check,
            authority,
            registered: Cell::new(false),
            ledger_custody: Cell::new(StartLedgerCustody::Unowned),
            title_owned: Cell::new(false),
            compensated: Cell::new(false),
        });
        let admission = AcceptedDirectInput {
            command: AcceptedExecutionCommand {
                key: record.key.clone(),
                chat_id: chat_id.clone(),
                client_request_id: input.client_request_id.clone(),
                turn_id: Some(turn_id.clone()),
                entry_id: None,
            },
            content: start.command.clone(),
            options: RunAgentTurnOptions {
                images,
                client_request_id: Some(input.client_request_id.clone()),
                client_message_id: Some(input.client_message_id.clone()),
                turn_id: Some(turn_id.clone()),
                command_type: Some(TurnCommandType::ChatStart),
                agent_settings: Some(start.agent_settings.clone()),
                managed_script_origin: start_options.managed_script_origin,
                script_profile: start_options.script_profile,
                script_control_guard: start_options.script_control_guard.clone(),
                ..Default::default()
            },
            user_message_presentation: input.user_message_presentation.clone(),
            settlement: Rc::new(ChatCommandSettlement::new(self.ledger.clone())),
            admission_deadline: Some(deadline),
            preparation: Some(preparation.clone()),
            dispatch: Some(Box::new({
                let owner = self.clone();
                let chat_id = chat_id.clone();
                let command = start.command.clone();
                move |admission| {
                    Box::pin(async move {
                        if let Some(launch) = delegated {
                            return delegated::dispatch(
                                owner,
                                chat_id,
                                command,
                                start_options,
                                admission,
                                launch,
                            )
                            .await;
                        }
                        start_options.execution_admission = Some(admission);
                        owner
                            .runner
                            .start_session(&chat_id, &command, start_options)
                            .await
                    })
                }
            })),
        };
        if delegated_start {
            if let Err(error) = self.queue.schedule_direct_input(admission).await {
                if preparation.compensated.get() {
                    return Err(delegated::AgentStartCompensatedError(error).into());
                }
                return Err(error);
            }
            if start.title.is_none() {
                self.generate_title(chat_id, &start.command);
            }
            return Ok(record);
        }
        self.queue.run_initial_input(admission).await?;
        if self.metadata.get_chat_metadata(chat_id).is_none() {
            self.metadata
                .add_new_chat_metadata(chat_id, &start.command)?;
        }
        if records_startup_preferences(input.origin) {
            self.settings
                .record_chat_startup(&json!({
                    "executorId": start.executor_id,
                    "projectPath": start.project_path,
                    "agentId": input.agent_id,
                    "model": input.model,
                    "apiProviderId": input.routing.api_provider_id,
                    "modelEndpointId": input.routing.model_endpoint_id,
                    "modelProtocol": input.routing.model_protocol,
                    "permissionMode": input.permission_mode,
                    "thinkingMode": input.thinking_mode,
                    "agentSettings": start.agent_settings,
                }))
                .await;
        }
        if start.title.is_none() {
            self.generate_title(chat_id, &start.command);
        }
        Ok(self
            .ledger
            .update_unless_status(
                &record.key,
                &[CommandLedgerStatus::Failed, CommandLedgerStatus::Finished],
                [
                    CommandLedgerChange::Status(CommandLedgerStatus::Running),
                    CommandLedgerChange::TurnId(Some(turn_id)),
                ],
            )
            .await?
            .unwrap_or(record))
    }

    pub fn cancel_title_generation(&self) {
        self.title_shutdown.cancel();
    }

    fn generate_title(&self, chat_id: &ChatId, prompt: &str) {
        if self.title_shutdown.is_cancelled() {
            return;
        }
        let generator = self.title_generator.clone();
        let signal = self.title_shutdown.clone();
        let chat = chat_id.clone();
        let prompt = prompt.to_owned();
        tokio::task::spawn_local(async move {
            generator
                .maybe_generate_chat_title(&chat, &prompt, Some(&signal))
                .await;
        });
    }

    async fn response(
        &self,
        chat_id: ChatId,
        record: CommandLedgerRecord,
        status: CommandStatus,
    ) -> ExecutionOperationResult<StartChatResponse> {
        let turn_id = record
            .turn_id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("Agent turn command {} has no turnId", record.key))?;
        let chat = if status == CommandStatus::Duplicate && !self.support.chats.has_chat(&chat_id) {
            None
        } else {
            Some(self.projector.require_chat(&chat_id).await?)
        };
        Ok(StartChatResponse {
            success: true,
            command_type: record.command_type,
            client_request_id: record.client_request_id,
            chat_id,
            turn_id,
            accepted_at: record.accepted_at,
            status,
            chat,
        })
    }
}

struct ManagedStartAttempt {
    turn_id: String,
    approved_project_path: String,
    script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    script_permissions: Option<garcon_contract::script_permissions::ScriptPermissions>,
    kind: ManagedStartKind,
    fence: ManagedAttemptFence,
}

struct ManagedStartProjectCheck {
    inspector: Rc<dyn ManagedProjectInspector>,
    requested: String,
    deadline: f64,
}

struct StartPreparation {
    chats: Rc<ChatRegistry>,
    remove_failed_start: Rc<RemoveFailedStart>,
    settings: Rc<SettingsStore>,
    metadata: Rc<MetadataIndex>,
    transcript_store: Rc<TranscriptLedgerStore>,
    transcript_service: Rc<TranscriptLedgerService>,
    logger: Rc<dyn Logger>,
    new_id: Rc<dyn Fn() -> String>,
    entry: NewChatRegistryEntry,
    title: Option<String>,
    origin: ChatStartOrigin,
    command: String,
    snapshot: Option<delegated::StartSnapshot>,
    target: ProspectiveLedger,
    signal: Option<CancellationToken>,
    script_guard: Option<crate::control_state::ScriptControlCheck>,
    fence: Option<ManagedAttemptFence>,
    project_check: Option<ManagedStartProjectCheck>,
    authority: Option<AssertAuthority>,
    registered: Cell<bool>,
    ledger_custody: Cell<StartLedgerCustody>,
    title_owned: Cell<bool>,
    compensated: Cell<bool>,
}

#[derive(Clone, Copy)]
enum StartLedgerCustody {
    Unowned,
    Seed,
    Promoted,
}

impl StartPreparation {
    fn child_reservation(&self) -> Option<&garcon_chats::store::WorkflowChildReservation> {
        self.fence.as_ref().and_then(ManagedAttemptFence::child)
    }

    fn check_script_guard(&self) -> ExecutionOperationResult<()> {
        if let Some(guard) = &self.script_guard {
            guard.check()?;
        }
        Ok(())
    }

    fn register_entry(&self) -> ExecutionOperationResult<()> {
        let entry = self.entry_with_boundary();
        let registered = if self.origin == ChatStartOrigin::AgentCommand
            && entry.entry.parent_chat_id.is_some()
        {
            self.chats.add_delegated_chat(entry)?
        } else {
            self.chats.register_chat(entry, self.child_reservation())?
        };
        self.registered.set(registered);
        Ok(())
    }

    fn entry_with_boundary(&self) -> NewChatRegistryEntry {
        let binding = create_preamble_boundary_binding(
            if self.snapshot.is_some() {
                LifecyclePreambleBoundaryKind::Fork
            } else {
                LifecyclePreambleBoundaryKind::NewChat
            },
            (self.new_id)(),
        );
        let mut entry = self.entry.clone();
        entry.entry.agent_ownership_epoch = binding.agent_ownership_epoch;
        entry.entry.pending_preamble_boundary = Some(binding.pending_preamble_boundary);
        entry
    }

    fn promote_target(&self, target: &ProspectiveLedger) -> ExecutionOperationResult<()> {
        if self.transcript_store.register_chat_key(&self.entry.id)? != *target.key() {
            return Err(LedgerAdmissionError::Retired.into());
        }
        self.ledger_custody.set(StartLedgerCustody::Promoted);
        Ok(())
    }

    async fn seed_and_register(
        &self,
        rows: &[garcon_ledger::contracts::LedgerRowDraft],
        view_id: garcon_ledger::contracts::TranscriptViewId,
        context: &DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<()> {
        let target = &self.target;
        self.ledger_custody.set(StartLedgerCustody::Seed);
        let seeded = self
            .transcript_store
            .seed_current_view(
                target.key(),
                garcon_ledger::store::InitializeViewInput {
                    view_id: Some(view_id),
                    content_start_ordinal: rows.len() as u64 + 1,
                    rows,
                },
            )
            .await?;
        let pin = self
            .transcript_store
            .probe_existing_pinned(target.key())
            .await?
            .ok_or("Seeded snapshot target is no longer available")?;
        delegated::check_signal(self.signal.as_ref())?;
        delegated::check_signal(Some(context.signal))?;
        self.check_script_guard()?;
        (context.assert_admission_active)()?;
        let id = &self.entry.id;
        if let Some(check) = &self.authority {
            check()?;
        }
        if !self.chats.can_register_chat(id, self.child_reservation()) {
            return Err(validation(
                ErrorCode::CHAT_ID_COLLISION,
                "Snapshot target already exists",
                409,
            )
            .into());
        }
        if self
            .transcript_store
            .current_view_for_pin(target.key(), &pin)?
            .as_ref()
            .is_none_or(|view| view.view_id != seeded.view_id)
        {
            return Err("Seeded snapshot target changed before registration".into());
        }
        self.promote_target(target)?;
        self.register_entry()
    }
}

#[async_trait(?Send)]
impl DirectInputPreparation for StartPreparation {
    fn operation(&self) -> DirectInputPreparationOperation {
        DirectInputPreparationOperation::ChatStart
    }

    async fn prepare(
        &self,
        context: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<crate::types::DirectInputPreparationOutcome> {
        let id = &self.entry.id;
        if let Some(fence) = &self.fence {
            fence.check()?;
        }
        self.check_script_guard()?;
        if let Some(check) = &self.authority {
            check()?;
        }
        delegated::check_signal(self.signal.as_ref())?;
        if let Some(snapshot) = &self.snapshot {
            if !self.chats.can_register_chat(id, self.child_reservation()) {
                return Err(validation(
                    ErrorCode::CHAT_ID_COLLISION,
                    "Snapshot target already exists",
                    409,
                )
                .into());
            }
            assert_snapshot_target_empty(&self.transcript_store, self.target.key()).await?;
            let target_view_id = self.transcript_store.new_view_id()?;
            let rows = snapshot
                .frozen_rows(&self.transcript_store, &target_view_id, context.signal)
                .await?;
            delegated::check_signal(self.signal.as_ref())?;
            (context.assert_admission_active)()?;
            if !self.chats.can_register_chat(id, self.child_reservation()) {
                return Err(validation(
                    ErrorCode::CHAT_ID_COLLISION,
                    "Snapshot target already exists",
                    409,
                )
                .into());
            }
            self.seed_and_register(&rows, target_view_id, &context)
                .await?;
        } else {
            assert_plain_target_absent(&self.transcript_store, self.target.key()).await?;
            if let Some(check) = &self.project_check {
                if !resolves_to_approved_project(
                    check.inspector.as_ref(),
                    &effective_executor_id(self.entry.entry.executor_id.as_deref()),
                    &check.requested,
                    &self.entry.entry.project_path,
                    read_before(Some(check.deadline), Some(context.signal.clone())),
                )
                .await?
                {
                    return Err(approved_start_project_changed().into());
                }
                if let Some(fence) = &self.fence {
                    fence.check()?;
                }
            }
            delegated::check_signal(self.signal.as_ref())?;
            delegated::check_signal(Some(context.signal))?;
            self.check_script_guard()?;
            if let Some(check) = &self.authority {
                check()?;
            }
            (context.assert_admission_active)()?;
            if !self.chats.can_register_chat(id, self.child_reservation()) {
                return Err(validation(
                    ErrorCode::CHAT_ID_COLLISION,
                    "Start target already exists",
                    409,
                )
                .into());
            }
            self.promote_target(&self.target)?;
            self.register_entry()?;
        }
        if !self.registered.get() {
            return Err(validation(
                ErrorCode::CHAT_ID_COLLISION,
                "Start target already exists",
                409,
            )
            .into());
        }
        if let Some(title) = &self.title {
            self.title_owned.set(true);
            self.settings.set_session_name(id, title).await?;
        }
        self.settings.ensure_in_normal(id).await?;
        self.chats.flush().await?;
        self.check_script_guard()?;
        if let Some(check) = &self.authority {
            check()?;
        }
        delegated::check_signal(self.signal.as_ref())?;
        (context.assert_admission_active)()?;
        if self.origin == ChatStartOrigin::AgentCommand
            && self.metadata.get_chat_metadata(id).is_none()
        {
            self.metadata.add_new_chat_metadata(id, &self.command)?;
        }
        Ok(Default::default())
    }

    async fn compensate(&self) -> ExecutionOperationResult<()> {
        let id = &self.entry.id;
        if self.registered.get() {
            (self.remove_failed_start)(id.clone()).await?;
            self.chats.flush().await?;
        }
        match self.ledger_custody.get() {
            StartLedgerCustody::Unowned => {}
            StartLedgerCustody::Seed => {
                self.transcript_store.delete_chat(self.target.key()).await?;
            }
            StartLedgerCustody::Promoted => {
                self.transcript_service
                    .delete_managed_chat(self.target.key())
                    .await?;
            }
        }
        if self.title_owned.get() {
            self.settings.remove_session_name(id).await?;
        }
        if self.registered.get()
            && let Err(error) = self.settings.remove_from_all_order_lists(id).await
        {
            self.logger.warn(&format!(
                "sessions: failed to remove {id} from order lists after startup failure: {error}"
            ));
        }
        self.compensated.set(true);
        Ok(())
    }
}

async fn assert_plain_target_absent(
    store: &Rc<TranscriptLedgerStore>,
    key: &LedgerKey,
) -> ExecutionOperationResult<()> {
    if store.probe_existing_pinned(key).await?.is_some() {
        return Err(validation(
            ErrorCode::CHAT_ID_COLLISION,
            format!("Session already exists: {}", key.chat_id()),
            409,
        )
        .into());
    }
    Ok(())
}

async fn assert_snapshot_target_empty(
    store: &Rc<TranscriptLedgerStore>,
    key: &LedgerKey,
) -> ExecutionOperationResult<()> {
    if let Some(pin) = store.probe_existing_pinned(key).await?
        && store.current_view_for_pin(key, &pin)?.is_some()
    {
        return Err(validation(
            ErrorCode::CHAT_ID_COLLISION,
            "Snapshot target already exists",
            409,
        )
        .into());
    }
    Ok(())
}

fn apply_chat_script_permissions(
    entry: &mut NewChatRegistryEntry,
    permissions: Option<&ScriptPermissions>,
) {
    if let Some(permissions) = permissions {
        entry.entry.chat_script_permissions = permissions.clone();
    }
}

fn apply_start_routing(entry: &mut NewChatRegistryEntry, routing: &CommandRoutingOverrides) {
    entry.entry.api_provider_id = routing
        .api_provider_id
        .as_deref()
        .and_then(NonEmptyTrimmedString::new);
    entry.entry.model_endpoint_id = routing
        .model_endpoint_id
        .as_deref()
        .and_then(NonEmptyTrimmedString::new);
    entry.entry.model_protocol = routing.model_protocol.as_option().copied();
}

fn requested_start_title(input: &ChatStartInput) -> Result<Option<String>, CommandValidationError> {
    match (input.origin, &input.title) {
        (ChatStartOrigin::AgentCommand, Some(title)) => {
            let value = Value::String(title.clone());
            Ok(
                garcon_contract::chat_row_contracts::parse_chat_row_title(&value)
                    .ok()
                    .flatten()
                    .map(str::to_owned),
            )
        }
        (ChatStartOrigin::Scheduled, Some(title)) => {
            normalize_scheduled_chat_title(&Value::String(title.clone()))
                .map(Some)
                .ok_or_else(|| {
                    validation(
                        ErrorCode::VALIDATION_FAILED,
                        "Invalid scheduled chat title",
                        400,
                    )
                })
        }
        _ => Ok(None),
    }
}

fn start_payload(
    input: &ChatStartInput,
    executor_id: &str,
    title: Option<&str>,
    snapshot: Option<&delegated::StartSnapshot>,
    managed: Option<&ManagedStartAttempt>,
    chat_script_permissions: Option<&ScriptPermissions>,
) -> Opaque {
    let mut payload = json!({
        "executorId": executor_id,
        "title": title,
        "transcriptSnapshot": snapshot,
        "origin": input.origin,
        "chatId": input.chat_id,
        "parentChatId": input.parent_chat_id,
        "clientMessageId": input.client_message_id,
        "agentId": input.agent_id,
        "projectPath": input.project_path,
        "command": input.command,
        "model": input.model,
        "images": input.images.as_deref().unwrap_or_default(),
        "apiProviderId": input.routing.api_provider_id,
        "modelEndpointId": input.routing.model_endpoint_id,
        "modelProtocol": input.routing.model_protocol,
        "permissionMode": input.permission_mode,
        "thinkingMode": input.thinking_mode,
        "agentSettings": input.agent_settings,
        "tags": input.tags,
        "orderedPreambleIds": input.ordered_preamble_ids,
        "userMessagePresentation": input.user_message_presentation,
    });
    if input.agent_settings.is_none() {
        payload
            .as_object_mut()
            .expect("start payload object")
            .shift_remove("agentSettings");
    }
    if let Some(managed) = managed {
        payload["approvedProjectPath"] = json!(managed.approved_project_path);
        payload["scriptPermissions"] = json!(managed.script_permissions);
    }
    if let Some(permissions) = chat_script_permissions {
        payload["chatScriptPermissions"] = json!(permissions);
    }
    Opaque::from_value(payload)
}

fn selection_error(
    error: garcon_stores::preambles::errors::PreambleDomainError,
) -> CommandValidationError {
    let code =
        registered_error_code(error.code.as_str()).unwrap_or(ErrorCode::PREAMBLE_VALIDATION_FAILED);
    validation(code, error.message, error.status)
}

fn approved_start_project_changed() -> CommandValidationError {
    validation(
        ErrorCode::PROJECT_PATH_CHANGED,
        "The workflow project no longer resolves to the approved folder.",
        409,
    )
}
