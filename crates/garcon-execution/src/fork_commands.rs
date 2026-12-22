use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::reference_retention::{ReferenceLease, ReferenceWrites, RetainReferences};
use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    chat_command_contracts::{
        ForkChatCommandRequest, ForkChatResponse, ForkRunCommandRequest, ForkRunCommandResponse,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    execution_defaults::{is_thinking_mode_supported, normalize_supported_thinking_mode},
    executors::{ExecutorId, effective_executor_id},
};
use garcon_interface::domain_error::{AssertAuthority, DomainError};
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_ledger::store::{LedgerKey, LedgerPin, TranscriptLedgerStore, TranscriptReadSignal};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    command_chat_projection::CommandChatProjection,
    command_ledger::{
        CommandLedgerChange, CommandLedgerDetail, CommandLedgerStatus, CommandTerminalStatus,
        ForkPreparationPhase, ForkPreparationState, LedgerAcceptInput, LedgerAcceptResult,
        PRE_SCHEDULE_FAILURE_ERROR_CODE, command_ledger_key,
    },
    command_project_path::ManagedProjectInspector,
    command_support::{
        accepted_record, assert_content, assert_receipt_payload, require_message_id,
        require_request_id, validation,
    },
    fork_chat::{
        ForkChatInput, ForkChatService, ForkCleanupErrors, ForkCreationCleanupError, ForkFidelity,
        ForkedChat, ManagedForkProject, NativeForkMaterializationUnknown, UnresolvedNativeFork,
        stale_managed_fork_project,
    },
    managed_operation::{
        ManagedAttemptFence, ManagedCheckpoint, ManagedForkPermissionPolicy, ManagedPointFork,
        ManagedStartKind,
    },
    runtime_router::session_lifecycle::NativeCheckpointProof,
    session_commands::{ScheduleAcceptedHttpRun, SessionCommands},
    session_types::{NativeForkCleanup, RunAgentTurnOptions},
    turn_identity::TurnCommandType,
    types::{
        DirectInputPreparation, DirectInputPreparationContext, DirectInputPreparationOperation,
        ExecutionOperationResult,
    },
};

mod source;
pub use source::ForkDispatchFence;

#[cfg(test)]
mod tests;

type NativeCheckpointLookup = Rc<dyn Fn(&str) -> Option<NativeCheckpointProof>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkRunOrigin {
    Browser,
    Programmatic,
}

pub struct ForkCommands {
    pub session: Rc<SessionCommands>,
    pub fork: Rc<ForkChatService>,
    pub projector: Rc<CommandChatProjection>,
    pub project_inspector: Rc<dyn ManagedProjectInspector>,
    pub current_native_point: NativeCheckpointLookup,
    pub checkpoint_chats: Rc<ReferenceWrites>,
    pub retain_executor_references: RetainReferences,
}

pub struct CapturedNativeCheckpoint {
    pub point: ManagedCheckpoint,
    _chat: ReferenceLease,
    _executor: ReferenceLease,
    _pin: LedgerPin,
}

impl std::fmt::Debug for CapturedNativeCheckpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CapturedNativeCheckpoint")
            .field("point", &self.point)
            .finish_non_exhaustive()
    }
}

struct ManagedForkRun {
    checkpoint: ManagedCheckpoint,
    child_agent_id: String,
    script_profile: garcon_contract::script_permissions::ScriptTurnProfile,
    script_permissions: Option<garcon_contract::script_permissions::ScriptPermissions>,
    permission_policy: ManagedForkPermissionPolicy,
    executor_id: ExecutorId,
    project_path: String,
    requested_project_path: String,
    turn_id: String,
    fence: ManagedAttemptFence,
}

struct ForkSelection {
    source_chat_id: ChatId,
    target_chat_id: ChatId,
    source: ChatRegistryEntry,
    up_to_ordinal: Option<u64>,
    fidelity: ForkFidelity,
}

async fn pin_script_fork_source(
    store: &Rc<TranscriptLedgerStore>,
    key: &LedgerKey,
    signal: TranscriptReadSignal<'_>,
    authority: &AssertAuthority,
) -> ExecutionOperationResult<LedgerPin> {
    signal.check()?;
    let pin = store
        .probe_existing_pinned(key)
        .await?
        .ok_or_else(|| DomainError::new_validation("The approved fork source is unavailable"))?;
    signal.check()?;
    authority()?;
    Ok(pin)
}

impl ForkCommands {
    pub async fn capture_current_native_checkpoint(
        self: &Rc<Self>,
        chat: &ChatId,
    ) -> ExecutionOperationResult<CapturedNativeCheckpoint> {
        let chat = chat.clone();
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_lock(chat.clone(), move |_| async move {
                let unavailable = || {
                    validation(
                        ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED,
                        "No exact, settled native checkpoint is available for the current chat.",
                        409,
                    )
                };
                let key = this.session.transcripts.capture_chat_key(&chat)?;
                let pin = this
                    .session
                    .transcripts
                    .probe_existing_pinned(&key)
                    .await?
                    .ok_or_else(unavailable)?;
                if this.session.queue.owns_execution(&chat)
                    || this.fork.ownership.has_pending(&chat)
                {
                    return Err(unavailable().into());
                }
                let proof = (this.current_native_point)(&chat).ok_or_else(unavailable)?;
                let source = source_chat(&this.session, &chat)?;
                let integration = this
                    .session
                    .directory
                    .require(&source.agent_id, source.executor_id.as_deref())?;
                let watermark = this.session.transcripts.high_watermark(&chat)?;
                if *proof.checkpoint.route != crate::managed_operation::checkpoint_route(&source)
                    || proof.ledger_key != key
                    || proof.checkpoint.transcript_view_id != watermark.view_id.as_str()
                    || proof.checkpoint.ordinal != watermark.ordinal
                    || proof.checkpoint.agent_ownership_epoch != source.agent_ownership_epoch
                    || source.agent_session_id.as_deref() != Some(proof.agent_session_id.as_str())
                    || integration.forking.is_none()
                    || integration.producers.scope()? != proof.scope
                {
                    return Err(unavailable().into());
                }
                let executor = (this.retain_executor_references)(&[proof.scope.executor_id], &[])?;
                let chat_lease = this.checkpoint_chats.retain([chat.to_string()]);
                Ok(CapturedNativeCheckpoint {
                    point: proof.checkpoint,
                    _chat: chat_lease,
                    _executor: executor,
                    _pin: pin,
                })
            })
            .await
    }

    pub async fn fork_chat(
        self: &Rc<Self>,
        input: ForkChatCommandRequest,
        cancel: CancellationToken,
    ) -> ExecutionOperationResult<ForkChatResponse> {
        self.fork_chat_with_authority(input, cancel, None).await
    }

    pub async fn fork_script_chat(
        self: &Rc<Self>,
        source_key: LedgerKey,
        chat_id: ChatId,
        restriction: garcon_contract::script_permissions::ScriptPermissions,
        allow_handoff_fork: bool,
        cancel: CancellationToken,
        authority: AssertAuthority,
    ) -> ExecutionOperationResult<()> {
        let source_chat_id = ChatId::parse_str(source_key.chat_id())?;
        let keys = [source_chat_id.clone(), chat_id.clone()];
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_locks(&keys, move |_| async move {
                if this.fork.ownership.has_pending(&chat_id)
                    || this.fork.ownership.has_pending(&source_chat_id)
                {
                    return Err(DomainError::new_ownership_transfer_pending().into());
                }
                let signal = TranscriptReadSignal::new(&cancel);
                let _pin = pin_script_fork_source(
                    &this.session.transcripts,
                    &source_key,
                    signal,
                    &authority,
                )
                .await?;
                let input = ForkChatCommandRequest {
                    source_chat_id,
                    chat_id,
                    up_to_ordinal: None,
                    transcript_view_id: None,
                    allow_handoff_fork: Some(allow_handoff_fork),
                    client_request_id: None,
                };
                let mut selection = this
                    .validate_fork(&input, false, None, Some(signal))
                    .await?;
                selection.source.script_permissions =
                    selection.source.script_permissions.intersect(&restriction);
                if !allow_handoff_fork {
                    selection.fidelity = ForkFidelity::RequiredNativeWhole;
                }
                selection
                    .create(&this.fork, signal, None, None, Some(&authority), false)
                    .await?;
                Ok(())
            })
            .await
    }

    pub async fn fork_chat_with_authority(
        self: &Rc<Self>,
        input: ForkChatCommandRequest,
        cancel: CancellationToken,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<ForkChatResponse> {
        let keys = [input.source_chat_id.clone(), input.chat_id.clone()];
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_locks(&keys, move |_| async move {
                if let Some(check) = &authority {
                    check()?;
                }
                let signal = TranscriptReadSignal::new(&cancel);
                let ledger = &this.session.ledger;
                let ownership_pending = this.fork.ownership.has_pending(&input.chat_id);
                let key = match &input.client_request_id {
                    Some(request) => {
                        let request = LedgerAcceptInput {
                            command_type: "fork".into(),
                            chat_id: input.chat_id.to_string(),
                            client_request_id: require_request_id(request)?.into(),
                            payload: fork_chat_payload(&input),
                            turn_id: None,
                            entry_id: None,
                        };
                        let accepted = if ownership_pending {
                            ledger
                                .observe(&request)
                                .await?
                                .ok_or_else(DomainError::new_ownership_transfer_pending)?
                        } else {
                            ledger.accept(&request).await?
                        };
                        let (record, duplicate) = accepted_record(accepted)?;
                        if duplicate && record.status == CommandLedgerStatus::Finished {
                            if let Some(check) = &authority {
                                check()?;
                            }
                            return Ok(ForkChatResponse {
                                success: true,
                                chat: this.projector.require_chat(&input.chat_id).await?.0,
                            });
                        }
                        Some(record.key)
                    }
                    None => None,
                };
                if ownership_pending {
                    return Err(DomainError::new_ownership_transfer_pending().into());
                }
                let result = async {
                    let selection = this
                        .validate_fork(&input, false, None, Some(signal))
                        .await?;
                    if let Some(check) = &authority {
                        check()?;
                    }
                    selection
                        .create(&this.fork, signal, None, None, authority.as_ref(), false)
                        .await
                }
                .await;
                if let Some(key) = key {
                    match &result {
                        Ok(_) => {
                            ledger
                                .settle_terminal(&key, CommandTerminalStatus::Finished, [])
                                .await?;
                        }
                        Err(error) => {
                            ledger
                                .settle_terminal(
                                    &key,
                                    CommandTerminalStatus::Failed,
                                    [
                                        CommandLedgerChange::Detail(CommandLedgerDetail::Error(
                                            Some(error.to_string()),
                                        )),
                                        CommandLedgerChange::Detail(
                                            CommandLedgerDetail::ErrorCode(Some(
                                                PRE_SCHEDULE_FAILURE_ERROR_CODE.into(),
                                            )),
                                        ),
                                    ],
                                )
                                .await?;
                        }
                    }
                }
                result?;
                Ok(ForkChatResponse {
                    success: true,
                    chat: this.projector.require_chat(&input.chat_id).await?.0,
                })
            })
            .await
    }

    pub async fn submit_fork_run(
        self: &Rc<Self>,
        input: ForkRunCommandRequest,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        self.submit_fork_run_with_authority(input, None).await
    }

    pub async fn submit_fork_run_with_authority(
        self: &Rc<Self>,
        input: ForkRunCommandRequest,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        self.submit_fork_run_from(input, ForkRunOrigin::Programmatic, authority)
            .await
    }

    pub async fn submit_fork_run_from(
        self: &Rc<Self>,
        input: ForkRunCommandRequest,
        origin: ForkRunOrigin,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        assert_content(&input.command, input.images.as_deref())?;
        let keys = [input.source_chat_id.clone(), input.chat_id.clone()];
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_locks(&keys, move |deadline| async move {
                this.submit_fork_run_locked(input, deadline, origin, None, authority)
                    .await
            })
            .await
    }

    pub async fn submit_managed_point_fork_run(
        self: &Rc<Self>,
        input: ManagedPointFork,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        if input.turn_id.is_empty() {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Managed forks require a reserved turn",
                400,
            )
            .into());
        }
        let ManagedPointFork {
            checkpoint,
            child_agent_id,
            script_profile,
            script_permissions,
            permission_policy,
            executor_id,
            project_path,
            requested_project_path,
            chat_id,
            client_request_id,
            client_message_id,
            turn_id,
            command,
            settings,
            fence,
        } = input;
        let request = ForkRunCommandRequest {
            client_request_id,
            client_message_id,
            source_chat_id: checkpoint.source.chat_id.clone(),
            expected_source: None,
            chat_id,
            command,
            allow_handoff_fork: None,
            images: None,
            permission_mode: settings.permission_mode,
            thinking_mode: settings.thinking_mode,
            agent_settings: settings.agent_settings,
            model: settings.model,
            routing: settings.routing,
        };
        assert_content(&request.command, None)?;
        let keys = [request.source_chat_id.clone(), request.chat_id.clone()];
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_locks(&keys, move |deadline| async move {
                this.submit_fork_run_locked(
                    request,
                    deadline,
                    ForkRunOrigin::Programmatic,
                    Some(ManagedForkRun {
                        checkpoint,
                        child_agent_id,
                        script_profile,
                        script_permissions,
                        permission_policy,
                        executor_id,
                        project_path,
                        requested_project_path,
                        turn_id,
                        fence,
                    }),
                    None,
                )
                .await
            })
            .await
    }

    async fn submit_fork_run_locked(
        &self,
        input: ForkRunCommandRequest,
        deadline: f64,
        origin: ForkRunOrigin,
        managed: Option<ManagedForkRun>,
        authority: Option<AssertAuthority>,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        if let Some(managed) = &managed {
            managed.fence.check()?;
        }
        let session = &self.session;
        let request = require_request_id(&input.client_request_id)?;
        let message = require_message_id(&input.client_message_id)?;
        let key = command_ledger_key("fork-run", &input.chat_id, request);
        let previous = session.ledger.get_record(&key).await;
        let ledger_input = LedgerAcceptInput {
            command_type: "fork-run".into(),
            chat_id: input.chat_id.to_string(),
            client_request_id: request.into(),
            payload: fork_run_payload(&input, message, managed.as_ref())?,
            turn_id: Some(
                managed
                    .as_ref()
                    .map_or_else(|| (session.new_id)(), |managed| managed.turn_id.clone()),
            ),
            entry_id: None,
        };
        let prepare =
            requires_fork_preparation(&input, origin, previous.as_ref(), &ledger_input.payload)?;

        let mut options = RunAgentTurnOptions {
            images: input.images,
            permission_mode: input.permission_mode,
            thinking_mode: input.thinking_mode,
            agent_settings: input.agent_settings,
            model: input.model,
            api_provider_id: input.routing.api_provider_id,
            model_endpoint_id: input.routing.model_endpoint_id,
            model_protocol: input.routing.model_protocol,
            command_type: Some(TurnCommandType::ForkRun),
            script_profile: managed
                .as_ref()
                .map(|attempt| attempt.script_profile)
                .unwrap_or_default(),
            approved_endpoint: managed
                .as_ref()
                .and_then(|attempt| attempt.fence.approved_endpoint())
                .cloned(),
            managed_script_origin: managed.is_some(),
            cli_authority: authority.clone(),
            ..Default::default()
        };
        let mut preparation: Option<Rc<dyn DirectInputPreparation>> = None;
        if prepare {
            let prepared = previous
                .as_ref()
                .and_then(|record| record.fork_preparation());
            let already_created =
                prepared.is_some() && session.support.chats.has_chat(&input.chat_id);
            if !already_created && self.fork.ownership.has_pending(&input.chat_id) {
                return Err(DomainError::new_ownership_transfer_pending().into());
            }
            let mut selection =
                if let (Some(expected), Some(state)) = (&input.expected_source, prepared) {
                    let child = session
                        .support
                        .chats
                        .get_chat(&input.chat_id)
                        .ok_or_else(source::stale)?;
                    source::check_registered_child(state, &input.source_chat_id, expected, &child)?;
                    let selection = ForkSelection {
                        source_chat_id: input.source_chat_id.clone(),
                        target_chat_id: input.chat_id.clone(),
                        source: child.clone(),
                        up_to_ordinal: None,
                        fidelity: ForkFidelity::Ordinary {
                            allow_handoff_fork: false,
                        },
                    };
                    let guard = ForkDispatchFence::new(self, &selection, expected.clone());
                    guard.bind(crate::fork_chat::ForkChildBinding::capture(&child))?;
                    guard.check()?;
                    options.fork_dispatch_fence = Some(guard);
                    selection
                } else {
                    let checkpoint = managed.as_ref().map(|managed| &managed.checkpoint);
                    self.validate_fork(
                        &ForkChatCommandRequest {
                            source_chat_id: input.source_chat_id.clone(),
                            chat_id: input.chat_id.clone(),
                            up_to_ordinal: checkpoint.map(|checkpoint| checkpoint.ordinal),
                            allow_handoff_fork: input.allow_handoff_fork,
                            transcript_view_id: checkpoint
                                .map(|checkpoint| checkpoint.transcript_view_id.clone()),
                            client_request_id: None,
                        },
                        already_created,
                        Some((&options, input.expected_source.as_ref())),
                        None,
                    )
                    .await?
                };
            if let Some(managed) = &managed {
                selection.require_native_point(managed)?;
                let route = &managed.checkpoint.route;
                let child = options.model_selection(&selection.source);
                if route.agent_id != managed.child_agent_id
                    || child.api_provider_id != route.selection.api_provider_id.as_deref()
                    || child.model_endpoint_id != route.selection.model_endpoint_id.as_deref()
                    || (!options.model_protocol.is_absent()
                        && options.model_protocol.as_option().copied()
                            != route.selection.model_protocol)
                {
                    return Err(validation(
                        ErrorCode::STALE_CHAT_OWNERSHIP,
                        "A native fork must use the checkpoint agent and provider route.",
                        409,
                    )
                    .into());
                }
                if managed.permission_policy == ManagedForkPermissionPolicy::SourceCeiling {
                    crate::fork_chat::require_non_widening_fork_mode(
                        selection.source.permission_mode,
                        input.permission_mode,
                    )?;
                }
                let source = &selection.source;
                let integration = session
                    .directory
                    .require(&source.agent_id, source.executor_id.as_deref())?;
                ManagedStartKind::Agent.validate_model(
                    &integration,
                    options.model.as_deref().unwrap_or(&source.model),
                )?;
            }
            assert_agent_available(&session.directory, &selection.source)?;
            let target = already_created
                .then(|| session.support.chats.get_chat(&input.chat_id))
                .flatten();
            let chat = target.as_ref().unwrap_or(&selection.source);
            session.assert_execution_effort(chat, &options)?;
            let model = options.model_selection(chat);
            assert_attachments_supported(
                &CatalogCapabilities::new(session.directory.clone(), session.catalog.clone()),
                AttachmentSupportInput {
                    model: Some(model.model),
                    api_provider_id: model.api_provider_id,
                    model_endpoint_id: model.model_endpoint_id,
                    ..AttachmentSupportInput::from_chat(
                        chat,
                        options.images.as_deref().unwrap_or_default(),
                    )
                },
            )?;
            let preparation_authority = match input.expected_source {
                Some(expected) if !already_created => {
                    options.fork_dispatch_fence =
                        Some(ForkDispatchFence::new(self, &selection, expected.clone()));
                    Some(
                        self.guard_source(expected, &selection, authority.clone())
                            .await?,
                    )
                }
                _ => authority.clone(),
            };
            preparation = Some(Rc::new(ForkRunPreparation {
                fork: self.fork.clone(),
                ledger: session.ledger.clone(),
                command_key: key,
                prompted: selection
                    .prompted_for_fork_run(session.queue.owns_execution(&selection.source_chat_id)),
                selection,
                already_created,
                fence: managed.as_ref().map(|managed| managed.fence.clone()),
                authority: preparation_authority,
                dispatch_fence: options.fork_dispatch_fence.clone(),
                project: managed.as_ref().map(|managed| ManagedForkProject {
                    fence: managed.fence.clone(),
                    permission_policy: managed.permission_policy,
                    inspector: self.project_inspector.clone(),
                    executor_id: managed.executor_id.clone(),
                    requested: managed.requested_project_path.clone(),
                    approved: managed.project_path.clone(),
                    deadline,
                    expected_route: managed.checkpoint.route.as_ref().clone(),
                    child_model: options.model.clone(),
                    permission_mode: input.permission_mode,
                    script_permissions: managed.script_permissions.clone().unwrap_or_default(),
                }),
                materialization_unknown: Cell::new(false),
                result: RefCell::default(),
                native_cleanup: RefCell::new(
                    prepared.and_then(|state| state.native_cleanup.as_option().cloned()),
                ),
                deferred_native_fork: prepared.and_then(|state| state.deferred_native_fork.clone()),
            }));
        }
        if let Some(check) = &authority {
            check()?;
        }
        let accepted = session.ledger.accept(&ledger_input).await?;
        if let Some(check) = &authority {
            check()?;
        }
        if let LedgerAcceptResult::Duplicate { record } = &accepted
            && record.status != CommandLedgerStatus::Accepted
        {
            session.support.throw_recorded_execution_failure(record)?;
        }
        let accepted = session
            .schedule_accepted_http_run_locked(
                accepted,
                ScheduleAcceptedHttpRun {
                    content: input.command,
                    client_message_id: message.into(),
                    options,
                    user_message_presentation: None,
                    admission_deadline: Some(deadline),
                    preparation,
                    handoff: false,
                },
            )
            .await?;
        Ok(ForkRunCommandResponse {
            accepted,
            relationships: Default::default(),
            chat: self.projector.require_chat(&input.chat_id).await?.0,
        })
    }

    async fn validate_fork(
        &self,
        input: &ForkChatCommandRequest,
        allow_existing: bool,
        turn: Option<(
            &RunAgentTurnOptions,
            Option<&garcon_contract::chat_command_contracts::ForkSourceExpectation>,
        )>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> ExecutionOperationResult<ForkSelection> {
        validate_fork_point(input)?;
        let session = &self.session;
        let expected = turn.and_then(|(_, expected)| expected);
        let turn = turn.map(|(options, _)| options);
        let mut source = source_chat(session, &input.source_chat_id)?;
        if let Some(expected) = expected {
            source::check_route(session, expected, &source)?;
        }
        let Some(integration) = session
            .directory
            .get(&source.agent_id, source.executor_id.as_deref())
        else {
            return Err(validation(
                ErrorCode::UNSUPPORTED_AGENT,
                format!("Fork unsupported for agent: {}", source.agent_id),
                422,
            )
            .into());
        };
        if let Some(options) = turn {
            source::check_permission(
                &source.agent_id,
                options.permission_mode.unwrap_or(source.permission_mode),
                &integration.descriptor.supported_permission_modes,
            )?;
        }
        if let Some(thinking) = turn.and_then(|turn| turn.thinking_mode)
            && !is_thinking_mode_supported(
                thinking,
                &integration.descriptor.supported_thinking_modes,
            )
        {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                format!(
                    "Thinking mode {} is not supported by {}",
                    thinking.as_str(),
                    source.agent_id
                ),
                422,
                false,
            )
            .into());
        }
        if !allow_existing && session.support.chats.has_chat(&input.chat_id) {
            return Err(validation(
                ErrorCode::CHAT_ID_COLLISION,
                format!("Session already exists: {}", input.chat_id),
                409,
            )
            .into());
        }
        if let Some(turn) = turn {
            normalize_source_thinking(&session.directory, &mut source)?;
            let target = allow_existing
                .then(|| session.support.chats.get_chat(&input.chat_id))
                .flatten();
            session.assert_execution_effort(target.as_ref().unwrap_or(&source), turn)?;
        }
        let key = session
            .transcripts
            .capture_chat_key(&input.source_chat_id)?;
        let view = session.support.adoption.ensure(&key, signal).await?;
        if let Some(signal) = signal {
            signal.check()?;
        }
        let mut source = source_chat(session, &input.source_chat_id)?;
        if let Some(expected) = expected {
            source::check_view(expected, view.view_id.as_str())?;
            source::check_route(session, expected, &source)?;
        }
        if input
            .transcript_view_id
            .as_deref()
            .is_some_and(|expected| expected != view.view_id.as_str())
        {
            return Err(crate::command_validation_error::CommandValidationError::new(ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The view changed since this fork point was chosen. Refetch and pick the message again.", 409, true).into());
        }
        normalize_source_thinking(&session.directory, &mut source)?;
        Ok(ForkSelection {
            source_chat_id: input.source_chat_id.clone(),
            target_chat_id: input.chat_id.clone(),
            source,
            up_to_ordinal: input.up_to_ordinal,
            fidelity: ForkFidelity::Ordinary {
                allow_handoff_fork: input.allow_handoff_fork.unwrap_or(false),
            },
        })
    }
}

pub(crate) fn assert_agent_available(
    directory: &garcon_remote_client::directory::AgentDirectory,
    source: &ChatRegistryEntry,
) -> ExecutionOperationResult<()> {
    if !directory
        .list(source.executor_id.as_deref())?
        .iter()
        .any(|integration| integration.descriptor.id == source.agent_id)
    {
        return Err(unsupported_agent(&source.agent_id).into());
    }
    Ok(())
}

pub(crate) fn normalize_source_thinking(
    directory: &garcon_remote_client::directory::AgentDirectory,
    source: &mut ChatRegistryEntry,
) -> ExecutionOperationResult<()> {
    let integration = directory
        .get(&source.agent_id, source.executor_id.as_deref())
        .ok_or_else(|| unsupported_agent(&source.agent_id))?;
    source.thinking_mode = normalize_supported_thinking_mode(
        &json!(source.thinking_mode),
        &integration.descriptor.supported_thinking_modes,
    );
    Ok(())
}

fn unsupported_agent(agent_id: &str) -> DomainError {
    DomainError::new(
        ErrorCode::UNSUPPORTED_AGENT,
        format!("Unsupported agent: {agent_id}"),
        422,
        false,
    )
}

pub(crate) fn source_chat(
    session: &SessionCommands,
    id: &ChatId,
) -> ExecutionOperationResult<ChatRegistryEntry> {
    session.support.chats.get_chat(id).ok_or_else(|| {
        validation(
            ErrorCode::SESSION_NOT_FOUND,
            "Source session not found",
            404,
        )
        .into()
    })
}

fn requires_fork_preparation(
    input: &ForkRunCommandRequest,
    origin: ForkRunOrigin,
    previous: Option<&crate::command_ledger::CommandLedgerRecord>,
    payload: &Opaque,
) -> ExecutionOperationResult<bool> {
    if let Some(record) = previous {
        assert_receipt_payload(record, payload)?;
        if record.status != CommandLedgerStatus::Accepted
            && !(record.status == CommandLedgerStatus::Failed
                && record
                    .error_code()
                    .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE))
        {
            return Ok(false);
        }
    }
    source::check_request(input, origin)?;
    Ok(true)
}

fn validate_fork_point(input: &ForkChatCommandRequest) -> ExecutionOperationResult<()> {
    let text = match (input.up_to_ordinal, input.transcript_view_id.as_ref()) {
        (Some(ordinal), _) if !(1..=9_007_199_254_740_991).contains(&ordinal) => {
            "upToOrdinal must be a positive safe integer"
        }
        (None, Some(_)) => "transcriptViewId requires upToOrdinal",
        (Some(_), None) => "upToOrdinal requires transcriptViewId",
        _ if input.source_chat_id == input.chat_id => "sourceChatId and chatId must differ",
        _ => return Ok(()),
    };
    Err(validation(ErrorCode::VALIDATION_FAILED, text, 400).into())
}

fn fork_chat_payload(input: &ForkChatCommandRequest) -> Opaque {
    let mut fields = serde_json::Map::new();
    fields.insert("sourceChatId".into(), json!(input.source_chat_id));
    fields.insert("chatId".into(), json!(input.chat_id));
    if let Some(ordinal) = input.up_to_ordinal {
        fields.insert("upToOrdinal".into(), json!(ordinal));
    }
    if let Some(view) = &input.transcript_view_id {
        fields.insert("transcriptViewId".into(), json!(view));
    }
    Value::Object(fields).into()
}

fn fork_run_payload(
    input: &ForkRunCommandRequest,
    message: &str,
    managed: Option<&ManagedForkRun>,
) -> ExecutionOperationResult<Opaque> {
    let mut payload = json!({
        "sourceChatId": input.source_chat_id, "chatId": input.chat_id, "clientMessageId": message,
        "command": input.command,
    });
    if let (Some(payload), Value::Object(fields)) =
        (payload.as_object_mut(), serde_json::to_value(input)?)
    {
        payload.extend(fields.into_iter().filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "clientRequestId"
                    | "clientMessageId"
                    | "sourceChatId"
                    | "chatId"
                    | "command"
                    | "allowHandoffFork"
            )
        }));
        if let Some(managed) = managed {
            payload.insert(
                "checkpoint".into(),
                serde_json::to_value(&managed.checkpoint)?,
            );
            payload.insert("turnId".into(), json!(managed.turn_id));
            payload.insert("childAgentId".into(), json!(managed.child_agent_id));
            payload.insert(
                "scriptPermissions".into(),
                json!(managed.script_permissions),
            );
            payload.insert("permissionPolicy".into(), json!(managed.permission_policy));
            payload.insert("executorId".into(), json!(managed.executor_id));
            payload.insert("projectPath".into(), json!(managed.project_path));
            payload.insert(
                "requestedProjectPath".into(),
                json!(managed.requested_project_path),
            );
        }
    }
    Ok(payload.into())
}

impl ForkSelection {
    fn prompted_for_fork_run(&self, source_active: bool) -> bool {
        match &self.fidelity {
            ForkFidelity::RequiredNativePoint { .. } => true,
            _ => self.up_to_ordinal.is_none() && !source_active,
        }
    }

    fn require_native_point(&mut self, managed: &ManagedForkRun) -> ExecutionOperationResult<()> {
        let checkpoint = &managed.checkpoint;
        if effective_executor_id(self.source.executor_id.as_deref()) != managed.executor_id {
            return Err(stale_managed_fork_project().into());
        }
        crate::fork_chat::check_managed_fork_route(&self.source, &checkpoint.route)?;
        if self.source.agent_ownership_epoch != checkpoint.agent_ownership_epoch {
            return Err(
                crate::command_validation_error::CommandValidationError::new(
                    ErrorCode::STALE_TRANSCRIPT_VIEW,
                    "The fork source changed owners since its checkpoint was captured.",
                    409,
                    false,
                )
                .into(),
            );
        }
        self.fidelity = ForkFidelity::RequiredNativePoint {
            transcript_view_id: checkpoint.transcript_view_id.clone(),
            anchor_ordinal: checkpoint.anchor_ordinal,
        };
        Ok(())
    }

    async fn create(
        &self,
        fork: &ForkChatService,
        signal: TranscriptReadSignal<'_>,
        expected_project_path: Option<&str>,
        project: Option<&ManagedForkProject>,
        authority: Option<&AssertAuthority>,
        prompted: bool,
    ) -> ExecutionOperationResult<ForkedChat> {
        let input = ForkChatInput {
            source: &self.source,
            source_chat_id: &self.source_chat_id,
            target_chat_id: &self.target_chat_id,
            signal,
            up_to_ordinal: self.up_to_ordinal,
            fidelity: self.fidelity.clone(),
        };
        fork.create_checked(input, expected_project_path, project, authority, prompted)
            .await
    }
}

struct ForkRunPreparation {
    fork: Rc<ForkChatService>,
    ledger: Rc<crate::command_ledger::CommandLedger>,
    command_key: String,
    prompted: bool,
    selection: ForkSelection,
    already_created: bool,
    fence: Option<ManagedAttemptFence>,
    authority: Option<AssertAuthority>,
    dispatch_fence: Option<ForkDispatchFence>,
    project: Option<ManagedForkProject>,
    materialization_unknown: Cell<bool>,
    result: RefCell<Option<ForkedChat>>,
    native_cleanup: RefCell<Option<NativeForkCleanup>>,
    deferred_native_fork: Option<crate::command_ledger::DeferredNativeFork>,
}

impl ForkRunPreparation {
    async fn record(
        &self,
        phase: ForkPreparationPhase,
        cleanup: OptionalNullable<NativeForkCleanup>,
        deferred_native_fork: Option<crate::command_ledger::DeferredNativeFork>,
    ) -> ExecutionOperationResult<()> {
        let child_ownership_epoch = self
            .result
            .borrow()
            .as_ref()
            .map(|result| result.binding.ownership_epoch().to_owned());
        self.ledger
            .update(
                &self.command_key,
                [CommandLedgerChange::Detail(
                    CommandLedgerDetail::ForkPreparation(Some(Box::new(ForkPreparationState {
                        phase,
                        child_ownership_epoch,
                        source_chat_id: self.selection.source_chat_id.to_string(),
                        native_cleanup: cleanup,
                        deferred_native_fork,
                    }))),
                )],
            )
            .await?;
        Ok(())
    }

    async fn restore_deferred_native_fork(
        &self,
    ) -> ExecutionOperationResult<Option<crate::session_types::NativeForkTurnPlan>> {
        let Some(deferred) = self.deferred_native_fork.clone() else {
            return Ok(None);
        };
        let source_key = self
            .fork
            .ledger
            .capture_chat_key(&self.selection.source_chat_id)?;
        let selected = garcon_ledger::store::TranscriptWatermark {
            view_id: garcon_ledger::contracts::transcript_view_id(&deferred.source_view_id)?,
            ordinal: deferred.source_ordinal,
        };
        let plan = self.fork.deferred_fork_plan(
            crate::fork_chat::DeferredForkSource {
                scope: deferred.scope.clone(),
                snapshot: deferred.source.clone(),
                chat_id: self.selection.source_chat_id.clone(),
                ledger_key: source_key,
                watermark: selected,
            },
            deferred.whole,
            deferred.fork,
        );
        plan.check_admission().await?;
        Ok(Some(plan))
    }
}

#[async_trait(?Send)]
impl DirectInputPreparation for ForkRunPreparation {
    fn operation(&self) -> DirectInputPreparationOperation {
        DirectInputPreparationOperation::ForkRun
    }

    async fn prepare(
        &self,
        input: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<crate::types::DirectInputPreparationOutcome> {
        if let Some(check) = &self.authority {
            check()?;
        }
        if self.already_created {
            return self
                .restore_deferred_native_fork()
                .await
                .map(|native_fork| crate::types::DirectInputPreparationOutcome { native_fork });
        }
        if let Some(fence) = &self.fence {
            fence.check()?;
        }
        self.record(
            ForkPreparationPhase::Creating,
            OptionalNullable::ABSENT,
            None,
        )
        .await?;
        if let Some(fence) = &self.fence {
            fence.check()?;
        }
        match self
            .selection
            .create(
                &self.fork,
                TranscriptReadSignal::new(input.signal),
                self.dispatch_fence
                    .as_ref()
                    .map(|fence| fence.expected_project_path()),
                self.project.as_ref(),
                self.authority.as_ref(),
                self.prompted,
            )
            .await
        {
            Ok(result) => {
                let cleanup = OptionalNullable::from(result.native_cleanup.clone());
                let native_fork = result.deferred_native_fork.clone();
                let deferred = native_fork.as_ref().map(|plan| plan.deferred().clone());
                let binding = self
                    .dispatch_fence
                    .as_ref()
                    .map_or(Ok(()), |guard| guard.bind(result.binding.clone()));
                self.result.replace(Some(result));
                binding?;
                self.record(ForkPreparationPhase::Created, cleanup, deferred)
                    .await?;
                if let Some(guard) = &self.dispatch_fence {
                    guard.check()?;
                }
                Ok(crate::types::DirectInputPreparationOutcome { native_fork })
            }
            Err(error) => {
                if error.is::<NativeForkMaterializationUnknown>() {
                    self.materialization_unknown.set(true);
                }
                if let Some(error) = error.downcast_ref::<ForkCreationCleanupError>() {
                    let cleanup = error.native_cleanup.clone();
                    self.native_cleanup.replace(Some(cleanup.clone()));
                    self.record(
                        ForkPreparationPhase::Creating,
                        OptionalNullable::some(cleanup),
                        None,
                    )
                    .await?;
                }
                Err(error)
            }
        }
    }

    async fn compensate(&self) -> ExecutionOperationResult<()> {
        let fork = self.result.take();
        if let Some(result) = fork {
            if let Err(error) = result.rollback().await {
                self.result.replace(Some(result));
                return Err(error);
            }
        } else {
            let local = self
                .fork
                .rollback_target(&self.selection.target_chat_id)
                .await;
            let cleanup = self.native_cleanup.borrow().clone();
            let native = if let Some(cleanup) = cleanup {
                self.fork.sessions.discard(&cleanup).await
            } else {
                Ok(())
            };
            ForkCleanupErrors::with_errors(
                format!("Failed to roll back fork {}", self.selection.target_chat_id),
                local.err().into_iter().chain(native.err()),
            )?;
            if self.materialization_unknown.get() {
                return Err(Box::new(UnresolvedNativeFork));
            }
        }
        self.native_cleanup.replace(None);
        Ok(())
    }
}

#[cfg(test)]
mod script_fork_tests {
    use super::*;
    use crate::fork_chat::tests::{ForkMode, fixture};

    #[tokio::test]
    async fn evicted_script_source_is_reopened_before_authority_and_released_on_refusal() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let (fork, _, source) = fixture(root.path(), ForkMode::Native, true).await;
                let store = fork.ledger;
                let key = store.capture_chat_key(&source.id).unwrap();
                let discovery = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                let approved = store.high_watermark(&source.id).unwrap();
                drop(discovery);
                store.evict_if_idle(&key).await.unwrap();
                assert!(store.high_watermark(&source.id).is_err());
                let allowed = Rc::new(Cell::new(true));
                let authority: AssertAuthority = Rc::new({
                    let store = store.clone();
                    let allowed = allowed.clone();
                    let id = source.id.clone();
                    move || {
                        assert_eq!(store.high_watermark(&id).unwrap(), approved);
                        if allowed.get() {
                            Ok(())
                        } else {
                            Err(DomainError::new_validation("Revoked"))
                        }
                    }
                });
                let cancel = CancellationToken::new();
                let signal = TranscriptReadSignal::new(&cancel);
                let pin = pin_script_fork_source(&store, &key, signal, &authority)
                    .await
                    .unwrap();
                store.evict_if_idle(&key).await.unwrap();
                assert!(store.high_watermark(&source.id).is_ok());
                drop(pin);
                allowed.set(false);
                assert!(
                    pin_script_fork_source(&store, &key, signal, &authority)
                        .await
                        .is_err()
                );
                store.evict_if_idle(&key).await.unwrap();
                assert!(store.high_watermark(&source.id).is_err());
            })
            .await;
    }
}
