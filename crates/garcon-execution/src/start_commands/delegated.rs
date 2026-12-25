use std::{error::Error, future::Future, rc::Rc};

use super::{
    ChatStartInput, ChatStartOrigin, CommandRoutingOverrides, CommandStatus,
    CommandValidationError, ErrorCode, ExecutionOperationResult, StartCommands,
    StartSessionOptions, TranscriptLedgerStore, validation,
};
use crate::{
    accepted_input_handler::ExecutionAggregateError,
    agent_start_selection_service::{
        DelegatedAuthority, DelegatedScriptCeiling, delegated_provider_mode_allowed,
        delegated_script_provider_mode_allowed, delegated_start_differs_from_parent,
    },
    command_project_path::StartProjectUnavailableError,
    control_state::ScriptControlCheck,
    execution_errors::{execution_domain_error, is_recoverable_preamble_admission_error},
    session_types::{ContextPreparationPhase, assert_execution_admission_open},
    types::PreparedTurnLedger,
};
use async_trait::async_trait;
use futures::TryStreamExt;
use garcon_base::{
    event_loop::EventLoopSteps, json_file_store::AtomicJsonWriteError, keyed_lock::LockAborted,
};
use garcon_chats::{
    agent_command_composition::AgentCommandLedgerNotices,
    agent_start_controller::{
        AcceptedAgentStart, AgentStartCommands, AgentStartFailure, AgentStartFailureKind,
        AgentStartRejection, AgentStartRequest,
    },
    agent_start_progress::AgentStartProgress,
    store::RegistryError,
};
use garcon_contract::{
    agent_start_progress::AgentStartProgressPhase,
    chat_id::ChatId,
    chat_parentage::{ChatLineage, ChatLineageKind},
    executors::effective_executor_id,
    garcon_agent_result::AgentPreambleRejectionReason,
    script_permissions::{ScriptPermissions, ScriptTurnProfile},
    start_selection::StartSelectionError,
};
use garcon_interface::execution::AgentExecutionAdmission;
use garcon_ledger::{
    contracts::{LedgerRowDraft, TranscriptViewId},
    projection::FrozenConversationDrafts,
    service::TranscriptLedgerService,
    store::{LedgerKey, LedgerPin, TranscriptReadSignal, TranscriptWatermark},
};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[cfg(test)]
mod action_tests;
#[cfg(test)]
mod launch_tests;

pub struct DelegatedStartCommands {
    commands: Rc<StartCommands>,
    progress_tasks: TaskTracker,
}

pub struct ApprovedScriptStart {
    pub presentation: Option<garcon_contract::user_message_presentation::UserMessagePresentation>,
    pub independent: bool,
    pub tags: Vec<String>,
    pub scripted: bool,
    pub permissions: ScriptPermissions,
    pub guard: ScriptControlCheck,
    pub preambles: Vec<String>,
    pub reference: Option<String>,
    pub authority: DelegatedAuthority,
}

pub(super) struct DelegatedLaunch {
    pub scripted: bool,
    pub reference: Option<String>,
    pub signal: CancellationToken,
    pub ready: oneshot::Receiver<()>,
    pub progress_tasks: TaskTracker,
    pub script_permissions: ScriptPermissions,
    pub guard: Option<ScriptControlCheck>,
}

impl DelegatedStartCommands {
    pub fn new(commands: Rc<StartCommands>, progress_tasks: TaskTracker) -> Self {
        Self {
            commands,
            progress_tasks,
        }
    }

    pub async fn submit_script_start_locked(
        &self,
        input: AgentStartRequest<'_>,
        approved: ApprovedScriptStart,
        signal: &CancellationToken,
        deadline: f64,
    ) -> Result<AcceptedAgentStart, AgentStartFailure> {
        self.commands
            .submit_agent_command_start_locked(
                input,
                signal,
                deadline,
                self.progress_tasks.clone(),
                Some(approved),
            )
            .await
            .map_err(start_failure)
    }
}

#[async_trait(?Send)]
impl AgentStartCommands for DelegatedStartCommands {
    async fn submit_agent_command_start_locked(
        &self,
        input: AgentStartRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
    ) -> Result<AcceptedAgentStart, AgentStartFailure> {
        self.commands
            .submit_agent_command_start_locked(
                input,
                signal,
                deadline,
                self.progress_tasks.clone(),
                None,
            )
            .await
            .map_err(start_failure)
    }
}

impl StartCommands {
    async fn submit_agent_command_start_locked(
        self: &Rc<Self>,
        input: AgentStartRequest<'_>,
        signal: &CancellationToken,
        deadline: f64,
        progress_tasks: TaskTracker,
        approved: Option<ApprovedScriptStart>,
    ) -> ExecutionOperationResult<AcceptedAgentStart> {
        check_signal(Some(signal))?;
        self.support.require_chat(input.parent_chat_id)?;
        let mut parent_policy = self
            .support
            .chats
            .script_policy(input.parent_chat_id)
            .ok_or("The parent script policy is unavailable")?
            .script_permissions;
        let was_explicitly_approved = approved.is_some();
        let presentation = approved
            .as_ref()
            .and_then(|start| start.presentation.clone());
        let independent = approved.as_ref().is_some_and(|start| start.independent);
        let tags = approved
            .as_ref()
            .map(|start| start.tags.clone())
            .unwrap_or_default();
        let scripted = approved.as_ref().is_some_and(|start| start.scripted);
        let (script_permissions, guard, preambles, reference, authority) = match approved {
            Some(approved) => {
                approved.guard.check()?;
                (
                    approved.permissions,
                    Some(approved.guard),
                    approved.preambles,
                    approved.reference,
                    approved.authority,
                )
            }
            None => {
                let guard = self.legacy_delegated_ceiling(&input, &mut parent_policy)?;
                (
                    parent_policy,
                    guard,
                    Vec::new(),
                    None,
                    DelegatedAuthority::Policy,
                )
            }
        };
        if self
            .transcript_store
            .existing_current_view(input.parent_chat_id)?
            .is_none_or(|current| &current.view_id != input.source_view_id)
        {
            return Err(validation(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The requesting transcript view is no longer current",
                409,
            )
            .into());
        }
        let snapshot = input
            .transcript_snapshot
            .map(|snapshot| -> ExecutionOperationResult<_> {
                if snapshot.source_chat_id != input.parent_chat_id
                    || snapshot.view_id != input.source_view_id
                {
                    return Err(validation(
                        ErrorCode::STALE_TRANSCRIPT_VIEW,
                        "Snapshot does not belong to the requesting view",
                        409,
                    )
                    .into());
                }
                Ok(StartSnapshot {
                    source_chat_id: parse_start_id(snapshot.source_chat_id, "parentChatId")?,
                    view_id: snapshot.view_id.clone(),
                    ordinal: snapshot.ordinal,
                    key: self
                        .transcript_store
                        .capture_chat_key(snapshot.source_chat_id)?,
                })
            })
            .transpose()?;
        let selection = input.selection;
        if was_explicitly_approved
            && !self
                .support
                .chats
                .get_chat(input.parent_chat_id)
                .is_some_and(|parent| {
                    delegated_script_provider_mode_allowed(
                        &self.directory,
                        &parent,
                        input.agent_id,
                        input.executor_id,
                        &selection,
                        authority,
                    )
                })
        {
            return Err(validation(
                ErrorCode::OPERATION_UNSUPPORTED,
                "The delegated provider permission mode is wider, unsupported, or not comparable",
                403,
            )
            .into());
        }
        let request = ChatStartInput {
            origin: ChatStartOrigin::AgentCommand,
            title: input.title.map(str::to_owned),
            client_request_id: input.client_request_id,
            client_message_id: input.client_message_id,
            chat_id: parse_start_id(input.chat_id, "chatId")?,
            parent_chat_id: if independent {
                None
            } else {
                Some(parse_start_id(input.parent_chat_id, "parentChatId")?)
            },
            agent_id: input.agent_id.into(),
            project_path: input.project_path.into(),
            executor_id: Some(input.executor_id.into()),
            model: selection.model_selection.model,
            routing: CommandRoutingOverrides {
                api_provider_id: selection.model_selection.api_provider_id.into(),
                model_endpoint_id: selection.model_selection.model_endpoint_id.into(),
                model_protocol: selection.model_selection.model_protocol.into(),
            },
            permission_mode: selection.permission_mode,
            thinking_mode: selection.thinking_mode,
            agent_settings: Some(selection.agent_settings),
            command: input.command.into(),
            images: None,
            tags,
            user_message_presentation: presentation,
            inter_agent_message: Some(
                garcon_contract::chat_message_coercion::InterAgentMessageMetadata {
                    from_run_id: None,
                    from_chat_id: Some(parse_start_id(input.parent_chat_id, "parentChatId")?),
                    format: garcon_contract::chat_message_coercion::InterAgentMessageFormat::Plain,
                },
            ),
            ordered_preamble_ids: Some(preambles),
        };
        if let Some(record) = self
            .replay_start(&request, snapshot.as_ref(), None, None)
            .await?
        {
            let replay = self
                .response(request.chat_id, record, CommandStatus::Duplicate)
                .await?;
            return Ok(AcceptedAgentStart {
                turn_id: replay.turn_id,
                start: Box::new(|| {}),
            });
        }
        let normalized = self
            .normalize_start(request, deadline, snapshot, None, None)
            .await?;
        if was_explicitly_approved && normalized.project_path != normalized.input.project_path {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "The approved delegated project changed before admission",
                409,
            )
            .into());
        }
        check_signal(Some(signal))?;
        if let Some(guard) = &guard {
            guard.check()?;
        }
        let (start, ready) = oneshot::channel();
        let record = self
            .admit_start(
                normalized,
                deadline,
                Some(DelegatedLaunch {
                    scripted,
                    reference,
                    signal: signal.clone(),
                    ready,
                    progress_tasks,
                    script_permissions,
                    guard,
                }),
                None,
                None,
            )
            .await?;
        let turn_id = record
            .turn_id
            .filter(|id| !id.is_empty())
            .ok_or("Accepted start has no turn identity")?;
        Ok(AcceptedAgentStart {
            turn_id,
            start: Box::new(move || {
                let _ = start.send(());
            }),
        })
    }

    fn legacy_delegated_ceiling(
        &self,
        input: &AgentStartRequest<'_>,
        policy: &mut ScriptPermissions,
    ) -> ExecutionOperationResult<Option<ScriptControlCheck>> {
        let workspace = self
            .settings
            .script_policy()
            .ok_or("Script settings are unavailable")?;
        let denied = || {
            validation(
                ErrorCode::VALIDATION_FAILED,
                "The delegated launch cannot widen its parent's provider or script permissions.",
                403,
            )
        };
        let chat = input.parent_chat_id.to_owned();
        let parent = self.support.chats.get_chat(&chat).ok_or_else(denied)?;
        if delegated_start_differs_from_parent(
            &parent,
            input.agent_id,
            input.executor_id,
            &input.selection,
        ) || !delegated_provider_mode_allowed(
            &self.directory,
            &parent,
            input.agent_id,
            input.executor_id,
            &input.selection,
        ) {
            return Err(denied().into());
        }
        let source_id = effective_executor_id(parent.executor_id.as_deref());
        let target_id = input.executor_id.to_owned();
        let source = DelegatedScriptCeiling::capture(&self.manager, &workspace, &source_id)
            .ok_or_else(denied)?;
        let target = DelegatedScriptCeiling::capture(&self.manager, &workspace, &target_id)
            .ok_or_else(denied)?;
        *policy = source.chat_limits(policy);
        if !source.permits_child(&target, policy, ScriptTurnProfile::Unattended, policy) {
            return Err(denied().into());
        }
        let (chats, settings, manager) = (
            self.support.chats.clone(),
            self.settings.clone(),
            self.manager.clone(),
        );
        Ok(Some(ScriptControlCheck::new(move || {
            chats.get_chat(&chat).as_ref() == Some(&parent)
                && settings.script_policy().is_some_and(|current| {
                    current.policy_revision == workspace.policy_revision
                        && DelegatedScriptCeiling::capture(&manager, &current, &source_id).as_ref()
                            == Some(&source)
                        && DelegatedScriptCeiling::capture(&manager, &current, &target_id).as_ref()
                            == Some(&target)
                })
        })))
    }
}

fn parse_start_id(id: &str, field: &str) -> Result<ChatId, CommandValidationError> {
    ChatId::parse_str(id).map_err(|_| {
        validation(
            ErrorCode::VALIDATION_FAILED,
            format!("Invalid {field}"),
            400,
        )
    })
}

pub(super) fn check_signal(signal: Option<&CancellationToken>) -> ExecutionOperationResult<()> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        Err(LockAborted.into())
    } else {
        Ok(())
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StartSnapshot {
    pub source_chat_id: ChatId,
    pub view_id: TranscriptViewId,
    pub ordinal: u64,
    #[serde(skip)]
    key: LedgerKey,
}

impl StartSnapshot {
    pub(super) async fn validate(
        &self,
        store: &Rc<TranscriptLedgerStore>,
    ) -> ExecutionOperationResult<()> {
        if self.ordinal == 0 || self.ordinal > 9_007_199_254_740_991 {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Snapshot requires a committed source ordinal",
                400,
            )
            .into());
        }
        let _pin = self.pin_source(store).await?;
        let tip = store.high_watermark(&self.source_chat_id)?;
        if tip.view_id != self.view_id || self.ordinal > tip.ordinal {
            return Err(validation(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                "Snapshot is outside the current parent transcript",
                409,
            )
            .into());
        }
        Ok(())
    }

    async fn pin_source(
        &self,
        store: &Rc<TranscriptLedgerStore>,
    ) -> ExecutionOperationResult<LedgerPin> {
        let pin = store
            .probe_existing_pinned(&self.key)
            .await?
            .ok_or_else(|| {
                validation(
                    ErrorCode::STALE_TRANSCRIPT_VIEW,
                    "Snapshot is outside the current parent transcript",
                    409,
                )
            })?;
        Ok(pin)
    }

    pub(super) fn lineage(&self) -> ChatLineage {
        ChatLineage {
            source_chat_id: self.source_chat_id.clone(),
            kind: ChatLineageKind::Fork,
            transcript_view_id: self.view_id.as_str().into(),
            ordinal: self.ordinal,
        }
    }

    pub(super) async fn frozen_rows(
        &self,
        store: &Rc<TranscriptLedgerStore>,
        target_view_id: &TranscriptViewId,
        signal: &CancellationToken,
    ) -> ExecutionOperationResult<Vec<LedgerRowDraft>> {
        let _pin = self.pin_source(store).await?;
        let watermark = TranscriptWatermark {
            view_id: self.view_id.clone(),
            ordinal: self.ordinal,
        };
        let mut pages = std::pin::pin!(store.row_pages_through(
            &self.source_chat_id,
            &watermark,
            1,
            Some(TranscriptReadSignal::new(signal)),
        ));
        let mut frozen_copy = FrozenConversationDrafts::new(target_view_id.clone());
        let mut steps = EventLoopSteps::new("freeze delegated start snapshot");
        while let Some(rows) = pages.try_next().await? {
            for row in rows {
                check_signal(Some(signal))?;
                frozen_copy.push(&row);
                steps.next().await;
            }
        }
        Ok(frozen_copy.into_drafts())
    }
}

pub(super) async fn dispatch(
    owner: Rc<StartCommands>,
    chat: ChatId,
    command: String,
    mut options: StartSessionOptions,
    admission: Rc<dyn AgentExecutionAdmission>,
    launch: DelegatedLaunch,
) -> ExecutionOperationResult<()> {
    let key = owner.transcript_service.capture_chat_key(&chat)?;
    let pin = owner.transcript_service.ensure_open_pinned(&key).await?;
    let progress = AgentStartProgress::new(
        Rc::new(AgentCommandLedgerNotices {
            store: owner.transcript_store.clone(),
            service: owner.transcript_service.clone(),
        }),
        &owner.transcript_service,
        &chat,
        options
            .turn_id
            .as_deref()
            .ok_or("Accepted start has no turn identity")?,
        admission.signal().clone(),
        launch.progress_tasks,
    )?;
    let ready: ExecutionOperationResult<()> = async {
        launch.ready.await.map_err(|_| LockAborted)?;
        assert_execution_admission_open(Some(admission.as_ref()), || Box::new(LockAborted))?;
        progress.report(AgentStartProgressPhase::PreparingContext, None)
    }
    .await;
    if let Err(error) = ready {
        progress.fail(error.as_ref());
        return Err(error);
    }
    options.on_context_preparation = Some(Rc::new({
        let progress = progress.clone();
        move |phase| {
            progress.report(
                match phase {
                    ContextPreparationPhase::CompactingContext => {
                        AgentStartProgressPhase::CompactingContext
                    }
                    ContextPreparationPhase::StartingAgent => {
                        AgentStartProgressPhase::StartingAgent
                    }
                },
                None,
            )
        }
    }));
    options.execution_admission = Some(Rc::new(ProgressAdmission {
        admission,
        progress: progress.clone(),
    }));
    settle_launch(&owner.transcript_service, &chat, &progress, async {
        let prepared = PreparedTurnLedger {
            key,
            pin,
            view: progress.view_id().clone(),
        };
        owner
            .runner
            .start_session_prepared(&command, options, prepared)
            .await
    })
    .await
}

async fn settle_launch(
    ledger: &TranscriptLedgerService,
    chat: &str,
    progress: &Rc<AgentStartProgress>,
    launch: impl Future<Output = ExecutionOperationResult<()>>,
) -> ExecutionOperationResult<()> {
    let result = launch.await;
    if let Err(error) = &result {
        ledger.capture_after_commit_dispatch(chat, || ()).await;
        progress.fail(error.as_ref());
    }
    result
}

struct ProgressAdmission {
    admission: Rc<dyn AgentExecutionAdmission>,
    progress: Rc<AgentStartProgress>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for ProgressAdmission {
    fn signal(&self) -> &CancellationToken {
        self.admission.signal()
    }

    fn abort_reason(&self) -> Option<String> {
        self.admission.abort_reason()
    }

    async fn mark_started(&self) -> ExecutionOperationResult<()> {
        self.admission.mark_started().await?;
        self.progress.report(AgentStartProgressPhase::Started, None)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Delegated start failed and its creation was fully compensated")]
pub(super) struct AgentStartCompensatedError(#[source] pub Box<dyn Error>);

fn start_failure(cause: Box<dyn Error>) -> AgentStartFailure {
    let failure = cause.as_ref();
    let kind = if let Some(compensated) = failure.downcast_ref::<AgentStartCompensatedError>() {
        AgentStartFailureKind::Compensated(start_rejection(compensated.0.as_ref()))
    } else if is_recoverable_preamble_admission_error(failure) {
        AgentStartFailureKind::Preamble(
            if execution_domain_error(failure)
                .is_some_and(|error| error.code == ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED)
            {
                AgentPreambleRejectionReason::SlashCommandBlocked
            } else {
                AgentPreambleRejectionReason::CompositionInvalid
            },
        )
    } else if failure.is::<ExecutionAggregateError>()
        || failure
            .downcast_ref::<AtomicJsonWriteError>()
            .is_some_and(|error| error.renamed)
        || matches!(failure.downcast_ref::<RegistryError>(), Some(RegistryError::Write(error)) if error.renamed)
    {
        AgentStartFailureKind::AggregateOrRenamed
    } else {
        AgentStartFailureKind::Rejected(start_rejection(failure))
    };
    AgentStartFailure { kind, cause }
}

fn start_rejection(error: &(dyn Error + 'static)) -> AgentStartRejection {
    if error.is::<StartProjectUnavailableError>() {
        return AgentStartRejection::ProjectUnavailable;
    }
    if let Some(selection) = error.downcast_ref::<StartSelectionError>() {
        return AgentStartRejection::Selection(selection.code);
    }
    let code = error
        .downcast_ref::<CommandValidationError>()
        .map(|error| error.code)
        .or_else(|| execution_domain_error(error).map(|error| error.code));
    code.map_or(
        AgentStartRejection::Other,
        AgentStartRejection::DomainOrValidation,
    )
}
