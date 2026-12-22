mod recovery;

use std::{
    error::Error,
    rc::Rc,
    task::{Context, Poll, Waker},
};

use async_trait::async_trait;
use garcon_base::{
    detached_failures::DetachedFailures, interactive_deadline::interactive_deadline,
    keyed_lock::KeyedLock,
};
use garcon_chats::{
    registry_contracts::ChatRegistryEntry,
    store::{
        ChatIncarnationToken, ChatMutationDurability, ChatRegistry, ChatRegistryPatch,
        RegistryDurability, WriteOutcome,
    },
};
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    execution_defaults::{is_thinking_mode_supported, normalize_supported_thinking_mode},
    models::validate_model_effort,
    permission_review::{PermissionConfirmation, PermissionOperation, PermissionReview},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::{
    domain_error::DomainError,
    execution::{
        AgentConfigurationValidation, AgentSessionConfiguration, AgentSessionConfigurationUpdate,
        AgentSessionConfigurationUpdates,
    },
    resources::{AgentResourceScope, ExecutorCallOptions},
    services::{AgentEndpoints, AgentSettings},
};
use garcon_stores::api_providers::endpoint_resolver::{
    ApiProviderEndpointResolver, ModelSelectionInput, PreviousModelSelectionInput,
    ResolvedModelSelection, assert_same_api_provider_boundary,
};
pub use recovery::SessionSettingsRecovery;
use recovery::{SettingsAttempt, refresh_required};
use serde_json::Value;
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    chat_execution_coordinator::ChatExecutionCoordinator,
    control_state::{StoredChatExecutionControlState, has_pending_turn_input},
    execution_planning::to_agent_endpoint_selection,
    interactive_read::read_before,
    permission_review::{PermissionReviewRequired, from_chat, needs_review, require_review},
    runtime_router::session_lifecycle::OwnershipTransferPending,
    session_types::AgentSessionSettingsPatch,
    types::{
        ChatExecutionCommands, ExecutionOperationResult, LocalExecutionFuture,
        TranscriptSnapshotReservation, execution_error_input,
    },
};
use garcon_remote_client::directory::AgentDirectory;

#[derive(Debug, Clone)]
pub struct AgentConfigurationInput {
    pub executor_id: Option<String>,
    pub agent_id: String,
    pub model: String,
    pub api_provider_id: Option<String>,
    pub model_endpoint_id: Option<String>,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub agent_settings: AgentSettingsEnvelope,
}

pub fn validate_selection_effort(
    resolver: &ApiProviderEndpointResolver,
    input: ModelSelectionInput<'_>,
    mode: ThinkingMode,
) -> ExecutionOperationResult<()> {
    if mode != ThinkingMode::Persistent {
        return Ok(());
    }
    let invalid = |message: String| -> Box<dyn Error> {
        DomainError::new(ErrorCode::VALIDATION_FAILED, message, 422, false).into()
    };
    let selection = resolver.resolve_selection(input)?;
    validate_model_effort(&selection.model, mode).map_err(|message| invalid(message.into()))
}

pub trait SettingsEndpointResolver {
    fn resolve_selection(
        &self,
        input: ModelSelectionInput<'_>,
    ) -> ExecutionOperationResult<ResolvedModelSelection>;
    fn describe_previous(
        &self,
        input: PreviousModelSelectionInput<'_>,
    ) -> ExecutionOperationResult<ResolvedModelSelection>;
    fn to_agent_endpoint_selection(
        &self,
        selection: &ResolvedModelSelection,
    ) -> ExecutionOperationResult<Option<AgentEndpointSelection>>;
    fn assert_endpoint_reference(
        &self,
        selection: &ResolvedModelSelection,
    ) -> ExecutionOperationResult<()>;
}

impl SettingsEndpointResolver for ApiProviderEndpointResolver {
    fn resolve_selection(
        &self,
        input: ModelSelectionInput<'_>,
    ) -> ExecutionOperationResult<ResolvedModelSelection> {
        Ok(ApiProviderEndpointResolver::resolve_selection(self, input)?)
    }

    fn describe_previous(
        &self,
        input: PreviousModelSelectionInput<'_>,
    ) -> ExecutionOperationResult<ResolvedModelSelection> {
        Ok(ApiProviderEndpointResolver::describe_previous(self, input)?)
    }

    fn to_agent_endpoint_selection(
        &self,
        selection: &ResolvedModelSelection,
    ) -> ExecutionOperationResult<Option<AgentEndpointSelection>> {
        to_agent_endpoint_selection(self, selection)
    }

    fn assert_endpoint_reference(
        &self,
        selection: &ResolvedModelSelection,
    ) -> ExecutionOperationResult<()> {
        Ok(self.resolve_endpoint_reference(selection).map(drop)?)
    }
}

#[async_trait(?Send)]
pub trait SettingsChatRegistry {
    fn incarnation(&self, chat_id: &str) -> Option<ChatIncarnationToken>;
    fn confirmed(&self, chat_id: &str) -> bool;
    async fn reconcile(self: Rc<Self>, chat_id: &str);
    fn get_chat(&self, chat_id: &str) -> Option<ChatRegistryEntry>;
    async fn update_chat_flushed(
        self: Rc<Self>,
        chat_id: &str,
        patch: ChatRegistryPatch,
    ) -> WriteOutcome;
}

#[async_trait(?Send)]
impl SettingsChatRegistry for ChatRegistry {
    fn incarnation(&self, chat_id: &str) -> Option<ChatIncarnationToken> {
        self.chat_incarnation(chat_id)
    }
    async fn reconcile(self: Rc<Self>, chat_id: &str) {
        self.reconcile_unknown_durability(chat_id).await;
    }
    fn confirmed(&self, chat_id: &str) -> bool {
        self.chat_mutation_durability(chat_id) == ChatMutationDurability::Confirmed
    }
    fn get_chat(&self, chat_id: &str) -> Option<ChatRegistryEntry> {
        ChatRegistry::get_chat(self, chat_id)
    }

    async fn update_chat_flushed(
        self: Rc<Self>,
        chat_id: &str,
        patch: ChatRegistryPatch,
    ) -> WriteOutcome {
        self.update_chat_outcome(chat_id, patch).await
    }
}

pub struct SettingsIntegration {
    pub scope: AgentResourceScope,
    pub literal_execution: bool,
    pub supported_thinking_modes: Vec<ThinkingMode>,
    pub endpoints: Option<Rc<dyn AgentEndpoints>>,
    pub configuration_validation: Option<Rc<dyn AgentConfigurationValidation>>,
    pub session_configuration: Option<Rc<dyn AgentSessionConfigurationUpdates>>,
    pub settings: Rc<dyn AgentSettings>,
}

pub trait SettingsIntegrationDirectory {
    fn require_ready_worker(&self, entry: &ChatRegistryEntry) -> ExecutionOperationResult<()>;

    fn check_session_configuration(
        &self,
        entry: &ChatRegistryEntry,
        integration: &SettingsIntegration,
    ) -> ExecutionOperationResult<()>;
    fn permission_modes(
        &self,
        _entry: &ChatRegistryEntry,
    ) -> ExecutionOperationResult<Vec<PermissionMode>> {
        Err("Permission modes unavailable".into())
    }

    fn require_settings_integration(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> ExecutionOperationResult<SettingsIntegration>;
}

impl SettingsIntegrationDirectory for AgentDirectory {
    fn require_ready_worker(&self, entry: &ChatRegistryEntry) -> ExecutionOperationResult<()> {
        self.require_ready(entry.executor_id.as_deref())?;
        Ok(())
    }

    fn check_session_configuration(
        &self,
        entry: &ChatRegistryEntry,
        integration: &SettingsIntegration,
    ) -> ExecutionOperationResult<()> {
        let current = self.require(&entry.agent_id, entry.executor_id.as_deref())?;
        if current.producers.scope()? != integration.scope {
            return Err(stale_settings());
        }
        match (
            &current.session_configuration,
            &integration.session_configuration,
        ) {
            (None, None) => Ok(()),
            (Some(now), Some(original)) if Rc::ptr_eq(now, original) => Ok(()),
            _ => Err(stale_settings()),
        }
    }
    fn permission_modes(
        &self,
        entry: &ChatRegistryEntry,
    ) -> ExecutionOperationResult<Vec<PermissionMode>> {
        let integration = self.require(&entry.agent_id, entry.executor_id.as_deref())?;
        Ok(integration.descriptor.supported_permission_modes.clone())
    }

    fn require_settings_integration(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> ExecutionOperationResult<SettingsIntegration> {
        let integration = self.require(agent_id, executor_id)?;
        Ok(SettingsIntegration {
            scope: integration.producers.scope()?,
            literal_execution: integration.literal_execution.is_some(),
            supported_thinking_modes: integration.descriptor.supported_thinking_modes.clone(),
            endpoints: integration.endpoints.clone(),
            configuration_validation: integration.configuration_validation.clone(),
            session_configuration: integration.session_configuration.clone(),
            settings: integration.settings.clone(),
        })
    }
}

pub type SettingsControlOperation<'a> = Box<
    dyn FnOnce(StoredChatExecutionControlState) -> LocalExecutionFuture<'a, ChatRegistryEntry> + 'a,
>;

#[async_trait(?Send)]
pub trait SettingsExecutionPort {
    fn settings_refreshed(&self, chat_id: &str);
    fn owns_execution(&self, chat_id: &str) -> bool;
    fn reserve_transcript_snapshot(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<TranscriptSnapshotReservation>;
    async fn release_transcript_snapshot(
        &self,
        reservation: &TranscriptSnapshotReservation,
    ) -> ExecutionOperationResult<()>;
    async fn read_chat_execution_control(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState>;
    fn with_chat_execution_control<'a>(
        &'a self,
        chat_id: &'a str,
        operation: SettingsControlOperation<'a>,
    ) -> LocalExecutionFuture<'a, ChatRegistryEntry>;
}

#[async_trait(?Send)]
impl SettingsExecutionPort for ChatExecutionCoordinator {
    fn settings_refreshed(&self, chat_id: &str) {
        ChatExecutionCoordinator::settings_refreshed(self, chat_id);
    }

    fn owns_execution(&self, chat_id: &str) -> bool {
        ChatExecutionCommands::owns_execution(self, chat_id)
    }

    fn reserve_transcript_snapshot(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<TranscriptSnapshotReservation> {
        ChatExecutionCommands::reserve_transcript_snapshot(self, chat_id)
    }

    async fn release_transcript_snapshot(
        &self,
        reservation: &TranscriptSnapshotReservation,
    ) -> ExecutionOperationResult<()> {
        ChatExecutionCommands::release_transcript_snapshot(self, reservation).await
    }

    async fn read_chat_execution_control(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<StoredChatExecutionControlState> {
        ChatExecutionCommands::read_chat_execution_control(self, chat_id).await
    }

    fn with_chat_execution_control<'a>(
        &'a self,
        chat_id: &'a str,
        operation: SettingsControlOperation<'a>,
    ) -> LocalExecutionFuture<'a, ChatRegistryEntry> {
        ChatExecutionCommands::with_chat_execution_control(self, chat_id, operation)
    }
}

pub type SettingsCommitCallback = dyn Fn(&str) -> ExecutionOperationResult<()>;

pub struct AgentSessionSettingsServiceOptions {
    pub recovery: Rc<SessionSettingsRecovery>,
    pub registry: Rc<dyn SettingsChatRegistry>,
    pub directory: Rc<dyn SettingsIntegrationDirectory>,
    pub endpoint_resolver: Rc<dyn SettingsEndpointResolver>,
    pub ownership_transfer_pending: Rc<OwnershipTransferPending>,
    pub get_execution: Rc<dyn Fn() -> Rc<dyn SettingsExecutionPort>>,
    pub has_admitted_provider_turn: Rc<dyn Fn(&str) -> bool>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub selection_admission_lock: Rc<KeyedLock>,
    pub on_committed: Option<Rc<SettingsCommitCallback>>,
    pub detached_failures: Rc<DetachedFailures>,
}

pub struct AgentSessionSettingsService {
    options: AgentSessionSettingsServiceOptions,
    deadline: Box<dyn Fn() -> f64>,
    mutations: TaskTracker,
}

struct PreparedUpdate<'a> {
    incarnation: Option<ChatIncarnationToken>,
    chat_id: &'a str,
    entry: ChatRegistryEntry,
    integration: SettingsIntegration,
    previous: ResolvedModelSelection,
    next: ResolvedModelSelection,
    patch: AgentSessionSettingsPatch,
    deadline: f64,
    signal: Option<CancellationToken>,
}

impl AgentSessionSettingsService {
    pub fn new(options: AgentSessionSettingsServiceOptions) -> Self {
        Self::with_deadline(options, interactive_deadline)
    }

    pub fn with_deadline(
        options: AgentSessionSettingsServiceOptions,
        deadline: impl Fn() -> f64 + 'static,
    ) -> Self {
        Self {
            options,
            deadline: Box::new(deadline),
            mutations: TaskTracker::new(),
        }
    }

    pub(crate) fn notify_committed(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if let Some(committed) = &self.options.on_committed {
            committed(chat_id)?;
        }
        Ok(())
    }

    pub async fn drain(&self) {
        self.mutations.close();
        self.mutations.wait().await;
    }

    pub async fn validate_configuration(
        &self,
        input: AgentConfigurationInput,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutionOperationResult<()> {
        let integration = self
            .options
            .directory
            .require_settings_integration(&input.agent_id, input.executor_id.as_deref())?;
        let resolved = self
            .options
            .endpoint_resolver
            .resolve_selection(ModelSelectionInput {
                executor_id: input.executor_id.as_deref(),
                agent_id: Some(&input.agent_id),
                model: &input.model,
                api_provider_id: input.api_provider_id.as_deref(),
                model_endpoint_id: input.model_endpoint_id.as_deref(),
            })?;
        if let Some(validation) = integration.configuration_validation.as_ref() {
            let configuration = AgentSessionConfiguration {
                model: resolved.model.clone(),
                permission_mode: input.permission_mode,
                thinking_mode: supported_thinking(input.thinking_mode, &integration),
                settings: integration.settings.parse(input.agent_settings)?,
                endpoint: self
                    .options
                    .endpoint_resolver
                    .to_agent_endpoint_selection(&resolved)?,
            };
            validation.validate(configuration, None, options).await?;
        }
        Ok(())
    }

    pub async fn update_session_settings(
        self: &Rc<Self>,
        chat_id: &str,
        patch: AgentSessionSettingsPatch,
        expected_agent_ownership_epoch: Option<&str>,
        signal: Option<CancellationToken>,
    ) -> ExecutionOperationResult<ChatRegistryEntry> {
        self.assert_no_pending_handoff(chat_id)?;
        let deadline = (self.deadline)();
        let service = self.clone();
        let chat_id = chat_id.to_owned();
        let epoch = expected_agent_ownership_epoch.map(str::to_owned);
        let incarnation = self.options.registry.incarnation(&chat_id);
        let mut operation = Box::pin(async move {
            service
                .options
                .chat_mutation_lock
                .run_exclusive(
                    &format!("chat:{chat_id}"),
                    || async {
                        if incarnation != service.options.registry.incarnation(&chat_id) {
                            return Err(stale_settings());
                        }
                        service
                            .update_locked(&chat_id, patch, epoch.as_deref(), signal, deadline)
                            .await
                    },
                    None,
                )
                .await?
        });
        if let Poll::Ready(result) = operation
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            return result;
        }
        let policy = self.options.detached_failures.clone();
        let (done, wait) = oneshot::channel();
        self.mutations.spawn_local(async move {
            if let Err(Err(error)) = done.send(operation.await) {
                policy.report(execution_error_input(error.as_ref()));
            }
        });
        wait.await?
    }

    pub fn assert_no_pending_handoff(&self, chat_id: &str) -> ExecutionOperationResult<()> {
        if (self.options.ownership_transfer_pending)(chat_id)
            && self.options.registry.get_chat(chat_id).is_some()
        {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        Ok(())
    }

    async fn update_locked(
        &self,
        chat_id: &str,
        patch: AgentSessionSettingsPatch,
        epoch: Option<&str>,
        signal: Option<CancellationToken>,
        deadline: f64,
    ) -> ExecutionOperationResult<ChatRegistryEntry> {
        self.assert_no_pending_handoff(chat_id)?;
        let entry = self
            .options
            .registry
            .get_chat(chat_id)
            .ok_or_else(|| missing_chat(chat_id))?;
        if epoch.is_some_and(|expected| expected != entry.agent_ownership_epoch) {
            return Err(DomainError::new(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Chat ownership changed before settings were updated.",
                409,
                false,
            )
            .into());
        }
        let integration = self
            .options
            .directory
            .require_settings_integration(&entry.agent_id, entry.executor_id.as_deref())?;
        let resolver = &self.options.endpoint_resolver;
        let previous = resolver.describe_previous(PreviousModelSelectionInput {
            model: &entry.model,
            api_provider_id: entry.api_provider_id.as_deref(),
            model_endpoint_id: entry.model_endpoint_id.as_deref(),
        })?;
        let next = resolver.resolve_selection(ModelSelectionInput {
            executor_id: entry.executor_id.as_deref(),
            agent_id: Some(&entry.agent_id),
            model: patch.model.as_deref().unwrap_or(&entry.model),
            api_provider_id: if patch.api_provider_id.is_absent() {
                entry.api_provider_id.as_deref()
            } else {
                patch.api_provider_id.as_deref()
            },
            model_endpoint_id: if patch.model_endpoint_id.is_absent() {
                entry.model_endpoint_id.as_deref()
            } else {
                patch.model_endpoint_id.as_deref()
            },
        })?;
        let reservation = if integration.literal_execution && previous.model != next.model {
            Some((self.options.get_execution)().reserve_transcript_snapshot(chat_id)?)
        } else {
            None
        };
        let update = PreparedUpdate {
            incarnation: self.options.registry.incarnation(chat_id),
            chat_id,
            entry,
            integration,
            previous,
            next,
            patch,
            deadline,
            signal,
        };
        let result = self.apply_update(reservation.as_ref(), update).await;
        if let Some(reservation) = reservation {
            (self.options.get_execution)()
                .release_transcript_snapshot(&reservation)
                .await?;
        }
        result
    }

    async fn apply_update(
        &self,
        reservation: Option<&TranscriptSnapshotReservation>,
        mut update: PreparedUpdate<'_>,
    ) -> ExecutionOperationResult<ChatRegistryEntry> {
        let PreparedUpdate {
            chat_id,
            ref entry,
            ref integration,
            ref previous,
            ref next,
            ref mut patch,
            deadline,
            ref mut signal,
            ..
        } = update;
        if reservation.is_some() {
            let control = (self.options.get_execution)()
                .read_chat_execution_control(chat_id)
                .await?;
            assert_empty_queue(&control)?;
        }
        let resolver = &self.options.endpoint_resolver;
        let endpoint = resolver.to_agent_endpoint_selection(next)?;
        if let Some(endpoint) = endpoint.as_ref() {
            let endpoints = integration.endpoints.as_ref().ok_or_else(|| {
                std::io::Error::other(format!(
                    "Agent integration {} does not accept API provider endpoints",
                    entry.agent_id
                ))
            })?;
            endpoints
                .validate(
                    endpoint.clone(),
                    Some(read_before(Some(deadline), signal.clone())),
                )
                .await?;
        }
        assert_same_api_provider_boundary(previous, next)?;
        let permission_mode = if patch.model.is_some()
            && patch.permission_mode.is_none()
            && let Some(supplied) = patch
                .browser_review
                .as_ref()
                .and_then(|review| review.confirmation.as_deref())
        {
            let proposed = selection_confirmation(
                chat_id,
                entry,
                previous,
                next,
                entry.permission_mode,
                SelectionChange::Settings,
            );
            review_model_permission(
                proposed,
                &self.options.directory.permission_modes(entry)?,
                supplied,
            )?
        } else {
            patch.permission_mode.unwrap_or(entry.permission_mode)
        };
        if let Some(mode) = patch.thinking_mode
            && !is_thinking_mode_supported(mode, &integration.supported_thinking_modes)
        {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                format!(
                    "Thinking mode {} is not supported by {}",
                    mode.as_str(),
                    entry.agent_id
                ),
                422,
                false,
            )
            .into());
        }
        let thinking_mode = supported_thinking(
            patch.thinking_mode.unwrap_or(entry.thinking_mode),
            integration,
        );
        let current_settings = match entry.agent_settings_by_id.get(&entry.agent_id) {
            Some(settings) => settings.clone(),
            None => integration.settings.defaults()?,
        };
        let current_settings = integration.settings.parse(current_settings)?;
        let settings = match patch.agent_settings_patch.take() {
            Some(patch) => integration
                .settings
                .apply_patch(current_settings.clone(), patch)?,
            None => current_settings.clone(),
        };
        let configuration = AgentSessionConfiguration {
            model: next.model.clone(),
            permission_mode,
            thinking_mode,
            settings,
            endpoint,
        };
        if let Some(validation) = integration.configuration_validation.as_ref() {
            self.options
                .directory
                .check_session_configuration(entry, integration)?;
            let changes_session = patch.permission_mode.is_some()
                || permission_mode != entry.permission_mode
                || previous.model != next.model
                || previous.endpoint_id != next.endpoint_id
                || previous.api_provider_id != next.api_provider_id
                || thinking_mode != supported_thinking(entry.thinking_mode, integration);
            validation
                .validate(
                    configuration.clone(),
                    entry
                        .agent_session_id
                        .as_deref()
                        .filter(|id| changes_session && !id.is_empty()),
                    Some(read_before(Some(deadline), signal.take())),
                )
                .await?;
        }
        if patch.browser_review.is_none() {
            resolver.assert_endpoint_reference(next)?;
        }

        let apply_and_persist = || self.settle_update(update, configuration, current_settings);
        self.options
            .selection_admission_lock
            .run_exclusive(
                &format!("chat:{chat_id}"),
                || async {
                    if reservation.is_none() {
                        return apply_and_persist().await;
                    }
                    let execution = (self.options.get_execution)();
                    execution
                        .with_chat_execution_control(
                            chat_id,
                            Box::new(|control| {
                                Box::pin(async move {
                                    assert_empty_queue(&control)?;
                                    apply_and_persist().await
                                })
                            }),
                        )
                        .await
                },
                None,
            )
            .await?
    }

    async fn settle_update(
        &self,
        update: PreparedUpdate<'_>,
        configuration: AgentSessionConfiguration,
        current_settings: AgentSettingsEnvelope,
    ) -> ExecutionOperationResult<ChatRegistryEntry> {
        let PreparedUpdate {
            incarnation,
            chat_id,
            entry,
            integration,
            previous,
            next,
            patch,
            deadline,
            ..
        } = update;
        let permission_mode = configuration.permission_mode;
        let resolver = &self.options.endpoint_resolver;
        let registry = self.options.registry.as_ref();
        let recovery = &self.options.recovery;
        let check = |expected: &ChatRegistryEntry| -> ExecutionOperationResult<()> {
            self.assert_no_pending_handoff(chat_id)?;
            let current = registry
                .get_chat(chat_id)
                .ok_or_else(|| missing_chat(chat_id))?;
            if incarnation != registry.incarnation(chat_id)
                || !registry.confirmed(chat_id)
                || current.agent_ownership_epoch != expected.agent_ownership_epoch
                || current.agent_session_id != expected.agent_session_id
                || current.native_session != expected.native_session
                || current.agent_settings_by_id != expected.agent_settings_by_id
                || current.thinking_mode != expected.thinking_mode
                || from_chat(&current, None) != from_chat(expected, None)
            {
                return Err(stale_settings());
            }
            self.options
                .directory
                .check_session_configuration(&current, &integration)
        };
        let browser_model = patch.model.is_some() && patch.browser_review.is_some();
        if (patch.permission_mode.is_some() || browser_model)
            && !registry.confirmed(chat_id)
            && incarnation == registry.incarnation(chat_id)
        {
            self.options.registry.clone().reconcile(chat_id).await;
        }
        check(&entry)?;
        let pending = recovery.get(chat_id, &entry, registry);
        let session_id = entry
            .agent_session_id
            .as_deref()
            .filter(|session| !session.is_empty());
        let request_refresh = pending.is_some() && patch.permission_mode.is_none();
        if request_refresh && !browser_model {
            return Err(refresh_required());
        }
        let confirmation = selection_confirmation(
            chat_id,
            &entry,
            &previous,
            &next,
            permission_mode,
            SelectionChange::Settings,
        );
        let replaced = pending
            .as_ref()
            .map(|record| record.provider_replaced(&integration))
            .transpose()?
            .unwrap_or(false);
        let check_replacement = || -> ExecutionOperationResult<()> {
            if replaced {
                if patch.browser_review.is_none()
                    || (self.options.get_execution)().owns_execution(chat_id)
                {
                    return Err(refresh_required());
                }
                self.options.directory.require_ready_worker(&entry)?;
            }
            Ok(())
        };
        check_replacement()?;
        let permission_mode_explicit = patch.permission_mode.is_some()
            || permission_mode != entry.permission_mode
            || request_refresh;
        let check_admission = || -> ExecutionOperationResult<()> {
            if integration.session_configuration.is_some()
                && permission_mode_explicit
                && (self.options.get_execution)().owns_execution(chat_id)
                && (session_id.is_none() || !(self.options.has_admitted_provider_turn)(chat_id))
            {
                return Err(DomainError::new(
                        ErrorCode::SESSION_BUSY,
                        "The provider has not admitted this turn. Retry the permission change after it starts.",
                        409, true,
                    ).into());
            }
            Ok(())
        };
        check_admission()?;
        if let Some(review) = &patch.browser_review {
            resolver.assert_endpoint_reference(&next)?;
            let modes = self.options.directory.permission_modes(&entry)?;
            if previous.api_provider_id.is_some()
                && previous.api_provider_id != next.api_provider_id
            {
                let source = resolver.describe_previous(PreviousModelSelectionInput {
                    model: &entry.model,
                    api_provider_id: entry.api_provider_id.as_deref(),
                    model_endpoint_id: entry.model_endpoint_id.as_deref(),
                })?;
                if provider_revision(&source) != provider_revision(&previous) {
                    return Err(DomainError::new(
                        ErrorCode::STALE_CHAT_OWNERSHIP,
                        "Provider configuration changed. Refresh before continuing.",
                        409,
                        false,
                    )
                    .into());
                }
            }
            let supplied = review.confirmation.as_deref();
            review_settings(&entry, confirmation.clone(), &modes, supplied)?;
            let live_needs_review = pending
                .as_ref()
                .is_some_and(|record| record.needs_review(&confirmation.target));
            if (request_refresh || live_needs_review) && supplied.is_none() {
                let mut supported_modes = modes;
                if permission_mode == PermissionMode::Plan
                    && !supported_modes.contains(&PermissionMode::Plan)
                {
                    supported_modes.push(PermissionMode::Plan);
                }
                return Err(PermissionReviewRequired(PermissionReview {
                    confirmation,
                    supported_modes,
                })
                .into());
            }
        }
        let prior = pending
            .as_ref()
            .and_then(|record| record.previous_for(&configuration))
            .unwrap_or_else(|| AgentSessionConfiguration {
                model: previous.model,
                permission_mode: pending.as_ref().map_or(entry.permission_mode, |record| {
                    record.source.permission_mode
                }),
                thinking_mode: supported_thinking(entry.thinking_mode, &integration),
                settings: current_settings,
                endpoint: previous.endpoint,
            });
        let live = integration
            .session_configuration
            .as_ref()
            .zip(session_id)
            .filter(|_| !replaced);
        let save_first = pending.is_some()
            || (permission_mode_explicit && patch.model.is_none())
            || needs_review(&confirmation.source, &confirmation.target)
            || (permission_mode.is_bypass() && permission_mode != entry.permission_mode);
        let apply = async |expected: &ChatRegistryEntry| -> ExecutionOperationResult<()> {
            if let Some((provider, session)) = live {
                check(expected)?;
                recovery.record(
                    chat_id,
                    incarnation.clone(),
                    &entry,
                    pending.as_ref().map_or_else(
                        || confirmation.source.clone(),
                        |record| record.prior_destination().clone(),
                    ),
                    Some((&integration, &prior)),
                    Some(SettingsAttempt {
                        configuration: configuration.clone(),
                        destination: confirmation.target.clone(),
                        conflicting_bypass_routes: pending
                            .as_ref()
                            .is_some_and(|record| record.conflicting_bypass_routes()),
                    }),
                );
                let applied = provider
                    .apply(
                        session,
                        AgentSessionConfigurationUpdate {
                            configuration: configuration.clone(),
                            permission_mode_explicit,
                        },
                        prior.clone(),
                        Some(ExecutorCallOptions {
                            dispatch_deadline: Some(deadline),
                            ..Default::default()
                        }),
                    )
                    .await;
                if let Err(error) = applied {
                    if !save_first
                        && refused_before_change(error.as_ref())
                        && incarnation == registry.incarnation(chat_id)
                    {
                        recovery.clear(chat_id);
                        (self.options.get_execution)().settings_refreshed(chat_id);
                    }
                    return Err(error);
                }
                check(expected)?;
            }
            Ok(())
        };
        if !save_first && live.is_some() {
            apply(&entry).await?;
            recovery.record(
                chat_id,
                incarnation.clone(),
                &entry,
                confirmation.target.clone(),
                live.map(|_| (&integration, &configuration)),
                None,
            );
            if patch.browser_review.is_some() {
                resolver.assert_endpoint_reference(&next)?;
            }
        }
        let mut settings_by_id = entry.agent_settings_by_id.clone();
        settings_by_id.insert(entry.agent_id.clone(), configuration.settings.clone());
        let updated = self
            .options
            .registry
            .clone()
            .update_chat_flushed(
                chat_id,
                ChatRegistryPatch {
                    model: Some(configuration.model.clone()),
                    api_provider_id: Some(
                        next.api_provider_id
                            .clone()
                            .and_then(NonEmptyTrimmedString::new),
                    ),
                    model_endpoint_id: Some(
                        next.endpoint_id
                            .clone()
                            .and_then(NonEmptyTrimmedString::new),
                    ),
                    model_protocol: Some(next.protocol),
                    permission_mode: Some(configuration.permission_mode),
                    thinking_mode: Some(configuration.thinking_mode),
                    agent_settings_by_id: Some(settings_by_id),
                    ..Default::default()
                },
            )
            .await;
        if (save_first || live.is_none())
            && pending.is_none()
            && incarnation == registry.incarnation(chat_id)
            && matches!(
                &updated,
                WriteOutcome::Installed { .. }
                    | WriteOutcome::Replaced {
                        installed: true,
                        ..
                    }
            )
        {
            recovery.record(
                chat_id,
                incarnation.clone(),
                &entry,
                confirmation.source.clone(),
                live.map(|_| (&integration, &prior)),
                None,
            );
        }
        let (updated, observer_error) = match updated {
            WriteOutcome::Missing => return Err(missing_chat(chat_id)),
            WriteOutcome::Rejected(error) => return Err(error.into()),
            WriteOutcome::Replaced { error, .. } => {
                return Err(error.map_or_else(stale_settings, |err| Box::new(err)));
            }
            WriteOutcome::Installed {
                update,
                sync_error,
                observer_error,
            } => {
                if incarnation != registry.incarnation(chat_id) {
                    return Err(stale_settings());
                }
                if let Some(error) = sync_error {
                    return Err(error.into());
                }
                if update.durability != RegistryDurability::Durable {
                    return Err(refresh_required());
                }
                (update.entry.entry, observer_error)
            }
        };
        if updated.agent_ownership_epoch != entry.agent_ownership_epoch
            || updated.agent_session_id != entry.agent_session_id
            || updated.native_session != entry.native_session
            || from_chat(&updated, confirmation.target.provider_revision) != confirmation.target
            || updated.thinking_mode != configuration.thinking_mode
            || updated.agent_settings_by_id.get(&entry.agent_id) != Some(&configuration.settings)
        {
            return Err(stale_settings());
        }
        check(&updated)?;
        check_replacement()?;
        if save_first {
            check_admission()?;
            resolver.assert_endpoint_reference(&next)?;
            apply(&updated).await?;
        }
        recovery.clear(chat_id);
        (self.options.get_execution)().settings_refreshed(chat_id);
        self.notify_committed(chat_id)?;
        if let Some(error) = observer_error {
            return Err(error.into());
        }
        Ok(updated)
    }
}

fn refused_before_change(error: &(dyn Error + 'static)) -> bool {
    use garcon_interface::errors::{
        AgentDeliveryOutcome, AgentIntegrationErrorCode as Code,
        executor_disconnect::{AgentFailure, agent_failure},
    };
    match agent_failure(error) {
        Some(AgentFailure::Call(call)) => matches!(
            call.outcome,
            AgentDeliveryOutcome::NotDispatched | AgentDeliveryOutcome::Rejected
        ),
        Some(AgentFailure::Integration(error)) => matches!(
            error.code,
            Code::INVALID_SETTINGS
                | Code::INVALID_ENDPOINT
                | Code::SESSION_BUSY
                | Code::EXECUTOR_BUSY
                | Code::BINARY_NOT_FOUND
        ),
        None => false,
    }
}

fn stale_settings() -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "Chat settings or provider session changed. Refresh before continuing.",
        409,
        false,
    )
    .into()
}

fn missing_chat(chat_id: &str) -> Box<dyn Error> {
    std::io::Error::other(format!("Session not found: {chat_id}")).into()
}

fn supported_thinking(mode: ThinkingMode, integration: &SettingsIntegration) -> ThinkingMode {
    normalize_supported_thinking_mode(
        &Value::String(mode.as_str().into()),
        &integration.supported_thinking_modes,
    )
}

fn assert_empty_queue(control: &StoredChatExecutionControlState) -> ExecutionOperationResult<()> {
    if has_pending_turn_input(control) {
        return Err(DomainError::new(
            ErrorCode::SESSION_BUSY,
            "Cannot change execution mode with queued input.",
            409,
            false,
        )
        .into());
    }
    Ok(())
}

fn review_model_permission(
    mut proposed: PermissionConfirmation,
    modes: &[PermissionMode],
    supplied: &PermissionConfirmation,
) -> ExecutionOperationResult<PermissionMode> {
    let source = &proposed.source;
    let target = &mut proposed.target;
    if source.permission_mode.is_bypass()
        && !supplied.target.permission_mode.is_bypass()
        && (source.api_provider_id != target.api_provider_id
            || source.model_endpoint_id != target.model_endpoint_id
            || source.model_protocol != target.model_protocol)
    {
        target.permission_mode = supplied.target.permission_mode;
    }
    let mode = target.permission_mode;
    require_review(proposed, modes, Some(supplied))?;
    Ok(mode)
}

fn review_settings(
    current: &ChatRegistryEntry,
    confirmation: PermissionConfirmation,
    modes: &[PermissionMode],
    supplied: Option<&PermissionConfirmation>,
) -> ExecutionOperationResult<()> {
    if current.agent_ownership_epoch != confirmation.agent_ownership_epoch
        || from_chat(current, confirmation.source.provider_revision) != confirmation.source
    {
        return Err(stale_settings());
    }
    review_stored_mode(confirmation, modes, supplied)
}

fn review_stored_mode(
    confirmation: PermissionConfirmation,
    modes: &[PermissionMode],
    supplied: Option<&PermissionConfirmation>,
) -> ExecutionOperationResult<()> {
    if confirmation.target.permission_mode == PermissionMode::Plan
        && supplied.is_some_and(|evidence| evidence != &confirmation)
    {
        return Err(DomainError::new(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "Chat settings changed. Refresh before continuing.",
            409,
            false,
        )
        .into());
    }
    if confirmation.target.permission_mode == PermissionMode::Plan {
        return Ok(());
    }
    require_review(confirmation, modes, supplied)
}

fn provider_revision(selection: &ResolvedModelSelection) -> Option<i64> {
    selection
        .endpoint
        .as_ref()?
        .credential
        .as_ref()
        .map(|credential| credential.revision)
}

pub(crate) enum SelectionChange<'a> {
    Settings,
    Run(&'a str),
    Project(&'a str),
}

pub(crate) fn selection_confirmation(
    chat_id: &str,
    entry: &ChatRegistryEntry,
    previous: &ResolvedModelSelection,
    next: &ResolvedModelSelection,
    permission_mode: PermissionMode,
    change: SelectionChange<'_>,
) -> PermissionConfirmation {
    let source = from_chat(entry, provider_revision(previous));
    let mut target = from_chat(entry, provider_revision(next));
    target.model.clone_from(&next.model);
    target.api_provider_id.clone_from(&next.api_provider_id);
    target.model_endpoint_id.clone_from(&next.endpoint_id);
    target.model_protocol = next.protocol;
    target.permission_mode = permission_mode;
    let (operation, request_id) = match change {
        SelectionChange::Settings => (PermissionOperation::Settings, None),
        SelectionChange::Run(request) => (PermissionOperation::Run, Some(request.to_owned())),
        SelectionChange::Project(path) => {
            target.project_path = path.into();
            (PermissionOperation::Project, None)
        }
    };
    PermissionConfirmation {
        operation,
        chat_id: chat_id.into(),
        request_id,
        agent_ownership_epoch: entry.agent_ownership_epoch.clone(),
        source,
        target,
    }
}

#[cfg(test)]
mod permission_tests {
    use super::*;
    use garcon_contract::preambles::ChatPreambleSelection;
    use garcon_js::OptionalNullable;

    fn saved() -> ChatRegistryEntry {
        ChatRegistryEntry {
            executor_id: OptionalNullable::some("local".into()),
            agent_id: "test".into(),
            agent_session_id: Some("native".into()),
            native_session: None,
            agent_ownership_epoch: "owner".into(),
            agent_settings_by_id: Default::default(),
            project_path: "/project".into(),
            tags: vec![],
            model: "medium".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            last_read_at: OptionalNullable::ABSENT,
            permission_mode: PermissionMode::BypassPermissions,
            script_permissions: Default::default(),
            chat_script_permissions: Default::default(),
            thinking_mode: ThinkingMode::High,
            carry_over_segments: vec![],
            native_seed_receipt: None,
            carry_over_migration_quarantine: None,
            pending_preamble_boundary: None,
            preamble_selection: ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
            parent_chat_id: None,
            script_launch: None,
            lineage: None,
        }
    }

    fn native() -> ResolvedModelSelection {
        ResolvedModelSelection {
            model: "medium".into(),
            api_provider_id: None,
            endpoint_id: None,
            protocol: None,
            is_local: false,
            executor_id: None,
            endpoint: None,
        }
    }

    #[test]
    fn storing_plan_and_retaining_it_on_model_edits_does_not_require_plan_execution() {
        let modes = [
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::ManualBypass,
            PermissionMode::BypassPermissions,
        ];
        for configured in [false, true] {
            let mut chat = saved();
            chat.permission_mode = PermissionMode::Default;
            let mut selection = native();
            if configured {
                chat.api_provider_id = NonEmptyTrimmedString::new("provider");
                chat.model_endpoint_id = NonEmptyTrimmedString::new("endpoint");
                chat.model_protocol =
                    Some(garcon_contract::api_providers::ApiProtocol::OpenAiCompatible);
                selection.api_provider_id = Some("provider".into());
                selection.endpoint_id = Some("endpoint".into());
                selection.protocol = chat.model_protocol;
            }
            let plan = selection_confirmation(
                "chat",
                &chat,
                &selection,
                &selection,
                PermissionMode::Plan,
                SelectionChange::Settings,
            );
            review_settings(&chat, plan.clone(), &modes, None).unwrap();
            review_settings(&chat, plan.clone(), &modes, Some(&plan)).unwrap();
            let mut stale = plan.clone();
            stale.source.project_path = "/other".into();
            let error = review_settings(&chat, plan, &modes, Some(&stale)).unwrap_err();
            let domain = error.downcast_ref::<DomainError>().unwrap();
            assert_eq!(domain.status, 409);
            assert_eq!(domain.code, ErrorCode::STALE_CHAT_OWNERSHIP);
            chat.permission_mode = PermissionMode::Plan;
            let mut next = selection.clone();
            next.model = "new-model".into();
            let retained = selection_confirmation(
                "chat",
                &chat,
                &selection,
                &next,
                chat.permission_mode,
                SelectionChange::Settings,
            );
            review_settings(&chat, retained, &modes, None).unwrap();
        }
    }

    #[test]
    fn provider_free_settings_allow_continuations_and_reductions_but_review_increases() {
        let modes = garcon_contract::chat_modes::PERMISSION_MODE_VALUES;
        for &mode in modes {
            let mut chat = saved();
            chat.permission_mode = mode;
            let change = |target| {
                selection_confirmation(
                    "chat",
                    &chat,
                    &native(),
                    &native(),
                    target,
                    SelectionChange::Settings,
                )
            };
            review_settings(&chat, change(mode), modes, None).unwrap();
            if mode != PermissionMode::Plan {
                review_settings(&chat, change(PermissionMode::Default), modes, None).unwrap();
            }
            if mode != PermissionMode::BypassPermissions {
                assert!(
                    review_settings(
                        &chat,
                        change(PermissionMode::BypassPermissions),
                        modes,
                        None
                    )
                    .unwrap_err()
                    .is::<PermissionReviewRequired>()
                );
            }
        }
    }

    #[test]
    fn permission_only_increase_requires_exact_evidence_even_with_the_same_epoch() {
        let mut chat = saved();
        chat.permission_mode = PermissionMode::Default;
        let mode = PermissionMode::ManualBypass;
        let change = |chat: &ChatRegistryEntry| {
            selection_confirmation(
                "chat",
                chat,
                &native(),
                &native(),
                mode,
                SelectionChange::Settings,
            )
        };
        let approved = change(&chat);
        assert!(
            review_settings(&chat, approved.clone(), &[mode], None)
                .unwrap_err()
                .is::<PermissionReviewRequired>()
        );
        review_settings(&chat, approved.clone(), &[mode], Some(&approved)).unwrap();
        assert!(review_settings(&chat, approved.clone(), &[], Some(&approved)).is_err());
        for current in [
            ChatRegistryEntry {
                permission_mode: PermissionMode::Plan,
                ..chat.clone()
            },
            ChatRegistryEntry {
                project_path: "/other".into(),
                ..chat.clone()
            },
            ChatRegistryEntry {
                model_endpoint_id: NonEmptyTrimmedString::new("other"),
                ..chat.clone()
            },
        ] {
            assert!(review_settings(&current, approved.clone(), &[mode], Some(&approved)).is_err());
            let error =
                review_settings(&current, change(&current), &[mode], Some(&approved)).unwrap_err();
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::STALE_CHAT_OWNERSHIP
            );
        }
    }

    #[test]
    fn endpoint_correction_requires_a_supported_safer_mode_and_exact_selection() {
        use PermissionMode::{BypassPermissions, ManualBypass, Plan};
        use garcon_contract::{
            agent_execution::{AgentCredentialReference, AgentCredentialReferenceKind},
            api_providers::ApiProtocol,
        };

        let chat = saved();
        let modes = [
            BypassPermissions,
            ManualBypass,
            PermissionMode::Default,
            Plan,
        ];
        let mut next = native();
        next.model = "next".into();
        let model_only = selection_confirmation(
            "chat",
            &chat,
            &native(),
            &next,
            chat.permission_mode,
            SelectionChange::Settings,
        );
        let mut choice = model_only.clone();
        choice.target.permission_mode = Plan;
        assert!(review_model_permission(model_only, &modes, &choice).is_err());

        next.api_provider_id = Some("provider".into());
        next.endpoint_id = Some("endpoint".into());
        next.protocol = Some(ApiProtocol::OpenAiCompatible);
        next.endpoint = Some(AgentEndpointSelection {
            proxy: Default::default(),
            api_provider_id: "provider".into(),
            endpoint_id: "endpoint".into(),
            provider_label: "Provider".into(),
            protocol: ApiProtocol::OpenAiCompatible,
            base_url: "https://example.invalid".into(),
            model: next.model.clone(),
            is_local: false,
            capabilities: None,
            headers: Default::default(),
            credential: Some(AgentCredentialReference {
                kind: AgentCredentialReferenceKind::ApiProviderEndpoint,
                api_provider_id: "provider".into(),
                endpoint_id: "endpoint".into(),
                revision: 4,
            }),
        });
        let mut proposed = selection_confirmation(
            "chat",
            &chat,
            &native(),
            &next,
            chat.permission_mode,
            SelectionChange::Settings,
        );
        assert_eq!(proposed.target.provider_revision, Some(4));
        let mut choice = proposed.clone();
        choice.target.permission_mode = Plan;
        assert_eq!(
            review_model_permission(proposed.clone(), &modes, &choice).unwrap(),
            Plan
        );
        let unsupported =
            review_model_permission(proposed.clone(), &[BypassPermissions], &choice).unwrap_err();
        assert_eq!(
            unsupported.downcast_ref::<DomainError>().unwrap().code,
            ErrorCode::VALIDATION_FAILED
        );
        let mut other_bypass = choice.clone();
        other_bypass.target.permission_mode = ManualBypass;
        let mut stale_source = choice.clone();
        stale_source.source.project_path = "/other".into();
        let mut stale_source_revision = choice.clone();
        stale_source_revision.source.provider_revision = Some(3);
        let mut stale_revision = choice.clone();
        stale_revision.target.provider_revision = Some(3);
        let mut other_endpoint = choice.clone();
        other_endpoint.target.model_endpoint_id = Some("other".into());
        let mut other_model = choice.clone();
        other_model.target.model = "other".into();
        for stale in [
            other_bypass,
            stale_source,
            stale_source_revision,
            stale_revision,
            other_endpoint,
            other_model,
        ] {
            let error = review_model_permission(proposed.clone(), &modes, &stale).unwrap_err();
            assert_eq!(
                error.downcast_ref::<DomainError>().unwrap().code,
                ErrorCode::STALE_CHAT_OWNERSHIP
            );
        }
        proposed.source.permission_mode = PermissionMode::Default;
        proposed.target.permission_mode = PermissionMode::Default;
        choice.source.permission_mode = PermissionMode::Default;
        assert!(review_model_permission(proposed, &modes, &choice).is_err());
    }

    #[test]
    fn run_and_project_bind_review_to_the_request_and_resolved_folder() {
        let chat = saved();
        let modes = [chat.permission_mode];
        let mut next = native();
        next.model = "other".into();
        let run = selection_confirmation(
            "chat",
            &chat,
            &native(),
            &next,
            chat.permission_mode,
            SelectionChange::Run("request"),
        );
        assert_eq!(run.operation, PermissionOperation::Run);
        assert_eq!(run.request_id.as_deref(), Some("request"));
        assert_eq!(run.target.model, "other");
        require_review(run.clone(), &modes, None).unwrap();
        next.api_provider_id = Some("profile".into());
        next.endpoint_id = Some("endpoint".into());
        let routed = selection_confirmation(
            "chat",
            &chat,
            &native(),
            &next,
            chat.permission_mode,
            SelectionChange::Run("request"),
        );
        assert!(
            require_review(routed.clone(), &modes, None)
                .unwrap_err()
                .is::<PermissionReviewRequired>()
        );
        assert!(
            require_review(routed, &modes, Some(&run))
                .unwrap_err()
                .is::<DomainError>()
        );
        let moved = selection_confirmation(
            "chat",
            &chat,
            &native(),
            &native(),
            chat.permission_mode,
            SelectionChange::Project("/resolved"),
        );
        assert_eq!(moved.operation, PermissionOperation::Project);
        assert_eq!(moved.request_id, None);
        assert_eq!(moved.target.project_path, "/resolved");
        assert!(
            require_review(moved.clone(), &modes, None)
                .unwrap_err()
                .is::<PermissionReviewRequired>()
        );
        require_review(moved.clone(), &modes, Some(&moved)).unwrap();
    }
}
