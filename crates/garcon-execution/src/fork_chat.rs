use std::{cell::RefCell, error::Error, future::ready, rc::Rc};

use async_trait::async_trait;
use futures::{TryStreamExt, future::LocalBoxFuture};
use garcon_base::{
    event_loop::EventLoopSteps,
    log::{Logger, create_logger},
};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    chat_title::resolve_chat_title,
    metadata_store::MetadataIndex,
    preambles::boundary::{LifecyclePreambleBoundaryKind, create_preamble_boundary_binding},
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_id::ChatId,
    chat_modes::PermissionMode,
    chat_parentage::{ChatLineage, ChatLineageKind},
    chat_types::ChatMessage,
    error_codes::ErrorCode,
    executors::{ExecutorId, effective_executor_id},
    preambles::ChatPreambleSelection,
    script_permissions::ScriptPermissions,
    transcript_notice_details::is_preamble_application_notice_detail,
};
use garcon_interface::domain_error::{AssertAuthority, DomainError, as_domain_error};
use garcon_interface::errors::executor_disconnect::as_agent_integration_error;
use garcon_interface::{
    errors::AgentIntegrationErrorCode, producer::AgentEstablishedSession,
    resources::AgentResourceScope,
};
use garcon_js::{Clock, clock::to_iso_string, json::Opaque};
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft, TranscriptViewId,
        is_conversational_ledger_row,
    },
    preamble_history::{PreambleHistoryCollector, retained_preamble_history_metadata},
    projection::FrozenConversationDrafts,
    store::{
        InitializeViewInput, LedgerKey, TranscriptLedgerStore, TranscriptReadSignal,
        TranscriptWatermark,
    },
};
use garcon_stores::settings::SettingsStore;
use uuid::Uuid;

use crate::{
    command_project_path::{ManagedProjectInspector, resolves_to_approved_project},
    command_support::validation,
    command_validation_error::CommandValidationError,
    fork_native_history_reader::ForkNativeHistoryInput,
    interactive_read::read_before,
    managed_operation::ManagedForkPermissionPolicy,
    session_types::{
        DeferredForkSourceAffinity, DeferredNativeFork, ForkedAgentSessionOutcome,
        NativeForkCleanup, NativeForkTurnPlan, StartedAgentSession,
    },
    types::ExecutionOperationResult,
};

#[cfg(test)]
pub(crate) mod tests;

pub struct ForkSessionRequest<'a> {
    pub expected_project_path: Option<&'a str>,
    pub source: &'a ChatRegistryEntry,
    pub source_chat_id: &'a ChatId,
    pub target_chat_id: &'a ChatId,
    pub point: Option<ForkSessionPoint<'a>>,
    pub prompted: bool,
    pub prompted_tip_meta: Option<Opaque>,
    pub signal: TranscriptReadSignal<'a>,
}

pub struct ForkSessionPoint<'a> {
    pub ordinal: u64,
    pub at_user_input: bool,
    pub provider_meta: Option<&'a Opaque>,
}

#[async_trait(?Send)]
pub trait ForkSessions {
    async fn fork(
        &self,
        request: ForkSessionRequest<'_>,
    ) -> ExecutionOperationResult<Option<ForkedAgentSessionOutcome>>;
    async fn discard(&self, cleanup: &NativeForkCleanup) -> ExecutionOperationResult<()>;
    async fn read_history(
        &self,
        input: ForkNativeHistoryInput<'_>,
    ) -> ExecutionOperationResult<Option<Vec<LedgerRowDraft>>>;
}

pub struct ForkChatService {
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub ledger: Rc<TranscriptLedgerStore>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub sessions: Rc<dyn ForkSessions>,
    pub clock: Rc<dyn Clock>,
    pub new_ownership_epoch: Option<Rc<dyn Fn() -> String>>,
}

pub struct ForkChatInput<'a> {
    pub source: &'a ChatRegistryEntry,
    pub source_chat_id: &'a ChatId,
    pub target_chat_id: &'a ChatId,
    pub signal: TranscriptReadSignal<'a>,
    pub up_to_ordinal: Option<u64>,
    pub fidelity: ForkFidelity,
}

pub(crate) struct ManagedForkProject {
    pub(crate) fence: crate::managed_operation::ManagedAttemptFence,
    pub(crate) inspector: Rc<dyn ManagedProjectInspector>,
    pub(crate) executor_id: ExecutorId,
    pub(crate) requested: String,
    pub(crate) approved: String,
    pub(crate) deadline: f64,
    pub(crate) expected_route: garcon_stores::workflows::records::CheckpointRoute,
    pub(crate) child_model: Option<String>,
    pub(crate) permission_mode: Option<PermissionMode>,
    pub(crate) script_permissions: ScriptPermissions,
    pub(crate) permission_policy: ManagedForkPermissionPolicy,
}

pub(crate) fn require_non_widening_fork_mode(
    source: PermissionMode,
    destination: Option<PermissionMode>,
) -> ExecutionOperationResult<()> {
    if destination.is_some_and(|mode| {
        !crate::agent_start_selection_service::provider_mode_is_narrower(source, mode)
    }) {
        return Err(validation(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "A managed fork cannot widen the current source's permission mode.",
            409,
        )
        .into());
    }
    Ok(())
}

pub(crate) fn check_managed_fork_route(
    source: &ChatRegistryEntry,
    expected: &garcon_stores::workflows::records::CheckpointRoute,
) -> ExecutionOperationResult<()> {
    if &crate::managed_operation::checkpoint_route(source) != expected {
        return Err(validation(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "The fork source no longer uses the approved agent and model route.",
            409,
        )
        .into());
    }
    Ok(())
}

struct LockedForkProject<'a> {
    approval: &'a ManagedForkProject,
    source_chat_id: &'a ChatId,
    source_epoch: &'a str,
    source_chat_script_permissions: &'a ScriptPermissions,
}

impl LockedForkProject<'_> {
    async fn check(
        &self,
        registry: &ChatRegistry,
        signal: TranscriptReadSignal<'_>,
        deadline: Option<f64>,
    ) -> ExecutionOperationResult<()> {
        let approval = self.approval;
        let current_path = || -> ExecutionOperationResult<_> {
            let current = registry
                .get_chat(self.source_chat_id)
                .filter(|source| {
                    source.agent_ownership_epoch == self.source_epoch
                        && &source.chat_script_permissions == self.source_chat_script_permissions
                        && effective_executor_id(source.executor_id.as_deref())
                            == approval.executor_id
                })
                .ok_or_else(stale_managed_fork_project)?;
            check_managed_fork_route(&current, &approval.expected_route)?;
            if approval.permission_policy == ManagedForkPermissionPolicy::SourceCeiling {
                require_non_widening_fork_mode(current.permission_mode, approval.permission_mode)?;
            }
            Ok(current.project_path)
        };
        let path = current_path()?;
        for candidate in std::iter::once(path.as_str())
            .chain((approval.requested != path).then_some(approval.requested.as_str()))
        {
            signal.check()?;
            if !resolves_to_approved_project(
                approval.inspector.as_ref(),
                &approval.executor_id,
                candidate,
                &approval.approved,
                read_before(deadline, Some(signal.token().clone())),
            )
            .await?
            {
                return Err(stale_managed_fork_project().into());
            }
        }
        signal.check()?;
        if current_path()? != path {
            return Err(stale_managed_fork_project().into());
        }
        Ok(())
    }
}

pub(crate) fn stale_managed_fork_project() -> CommandValidationError {
    validation(
        ErrorCode::STALE_CHAT_OWNERSHIP,
        "The fork source no longer uses the approved executor and project path.",
        409,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkFidelity {
    RequiredNativeWhole,
    Ordinary {
        allow_handoff_fork: bool,
    },
    RequiredNativePoint {
        transcript_view_id: String,
        anchor_ordinal: u64,
    },
}

impl ForkFidelity {
    fn allows_handoff_fork(&self) -> bool {
        matches!(
            self,
            Self::Ordinary {
                allow_handoff_fork: true
            }
        )
    }
}

fn warn_seed_cleanup(chat: &str, error: &dyn Error) {
    create_logger("chats:fork").warn(&format!(
        "Failed to remove partially seeded fork {chat}: {error}"
    ));
}

#[derive(Clone)]
pub(crate) struct ForkChildBinding {
    epoch: String,
    session_id: Option<String>,
    native_session: Option<garcon_interface::transcript::AgentNativeSessionRef>,
}

impl ForkChildBinding {
    pub(crate) fn ownership_epoch(&self) -> &str {
        &self.epoch
    }

    pub(crate) fn capture(child: &ChatRegistryEntry) -> Self {
        Self {
            epoch: child.agent_ownership_epoch.clone(),
            session_id: child.agent_session_id.clone(),
            native_session: child.native_session.clone(),
        }
    }

    pub(crate) fn matches(&self, child: &ChatRegistryEntry) -> bool {
        self.epoch == child.agent_ownership_epoch
            && self.session_id == child.agent_session_id
            && self.native_session == child.native_session
    }
}

pub(crate) struct DeferredForkSource {
    pub(crate) scope: AgentResourceScope,
    pub(crate) snapshot: DeferredForkSourceAffinity,
    pub(crate) chat_id: ChatId,
    pub(crate) ledger_key: LedgerKey,
    pub(crate) watermark: TranscriptWatermark,
}

pub struct ForkedChat {
    pub(crate) binding: ForkChildBinding,
    pub source_chat_id: ChatId,
    pub chat_id: ChatId,
    pub agent_id: String,
    pub agent_session_id: Option<String>,
    pub native_cleanup: Option<NativeForkCleanup>,
    pub deferred_native_fork: Option<NativeForkTurnPlan>,
    rollback: ForkRollback,
}

impl ForkedChat {
    pub async fn rollback(&self) -> ExecutionOperationResult<()> {
        self.rollback.run().await
    }
}

#[derive(Debug, thiserror::Error)]
#[error("The native fork may exist on the source executor: {source}")]
pub struct NativeForkMaterializationUnknown {
    #[source]
    source: Box<dyn Error>,
}

#[derive(Debug, thiserror::Error)]
#[error("The native fork may still exist on the source executor")]
pub struct UnresolvedNativeFork;

#[derive(Debug, thiserror::Error)]
#[error("{failure}")]
pub struct ForkCreationCleanupError {
    #[source]
    failure: ForkCleanupErrors,
    pub native_cleanup: NativeForkCleanup,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ForkCleanupErrors {
    message: String,
    #[source]
    primary: Box<dyn Error>,
    pub other: Vec<Box<dyn Error>>,
}

impl ForkCleanupErrors {
    pub(crate) fn with_errors(
        message: String,
        errors: impl IntoIterator<Item = Box<dyn Error>>,
    ) -> ExecutionOperationResult<()> {
        let mut errors = errors.into_iter();
        match errors.next() {
            Some(primary) => Err(Box::new(Self {
                message,
                primary,
                other: errors.collect(),
            })),
            None => Ok(()),
        }
    }
}

impl ForkChatService {
    pub async fn create(&self, input: ForkChatInput<'_>) -> ExecutionOperationResult<ForkedChat> {
        self.create_checked(input, None, None, None, false).await
    }

    pub(crate) async fn create_checked(
        &self,
        input: ForkChatInput<'_>,
        expected_project_path: Option<&str>,
        approval: Option<&ManagedForkProject>,
        authority: Option<&AssertAuthority>,
        prompted: bool,
    ) -> ExecutionOperationResult<ForkedChat> {
        if let Some(check) = authority {
            check()?;
        }
        let ForkChatInput {
            source,
            source_chat_id,
            target_chat_id,
            signal,
            up_to_ordinal,
            fidelity,
        } = input;
        let source_thinking_mode = self
            .registry
            .get_chat(source_chat_id)
            .map_or(source.thinking_mode, |entry| entry.thinking_mode);
        let allow_handoff_fork = fidelity.allows_handoff_fork();
        let required_point = match &fidelity {
            ForkFidelity::RequiredNativePoint {
                transcript_view_id,
                anchor_ordinal,
            } => {
                if up_to_ordinal.is_none() {
                    return Err(native_point_refused(
                        ErrorCode::VALIDATION_FAILED,
                        "A required native point fork needs a fork point",
                    )
                    .into());
                }
                Some((transcript_view_id.as_str(), *anchor_ordinal))
            }
            ForkFidelity::Ordinary { .. } | ForkFidelity::RequiredNativeWhole => None,
        };
        signal.check()?;
        let started_at = self.clock.now_ms();
        let source_key = self.ledger.capture_chat_key(source_chat_id)?;
        let source_pin = self
            .ledger
            .probe_existing_pinned(&source_key)
            .await?
            .ok_or_else(|| unavailable("Source transcript is unavailable"))?;
        signal.check()?;
        let source_view = self
            .ledger
            .current_view_for_pin(&source_key, &source_pin)?
            .ok_or_else(|| unavailable("Source transcript is unavailable"))?;
        if let Some((expected_view, _)) = required_point
            && source_view.view_id.as_str() != expected_view
        {
            return Err(stale_native_point().into());
        }
        let watermark = self.ledger.high_watermark(source_chat_id)?;
        let ordinal = up_to_ordinal.unwrap_or(watermark.ordinal);
        if ordinal > watermark.ordinal {
            return Err(unavailable("Fork message is outside the source transcript").into());
        }
        let selected = TranscriptWatermark {
            view_id: watermark.view_id,
            ordinal,
        };
        let (rows, requires_materialization) = self
            .ledger
            .row_pages_through(source_chat_id, &selected, 1, Some(signal))
            .try_fold(
                (Vec::new(), false),
                |(mut rows, mut requires_materialization), page| {
                    for row in page {
                        if row.ordinal >= source_view.content_start_ordinal {
                            requires_materialization |= match &row.data {
                                LedgerRowData::ProviderRow {
                                    message: ChatMessage::Compaction(_),
                                } => true,
                                LedgerRowData::Session { .. } => {
                                    row.provider_meta.as_ref().is_some_and(|meta| {
                                        meta.get("garconPreambleHistory").is_some()
                                    })
                                }
                                _ => false,
                            };
                        }
                        rows.push(row);
                    }
                    ready(Ok((rows, requires_materialization)))
                },
            )
            .await?;
        drop(source_pin);
        signal.check()?;
        if matches!(rows.last().map(|row| &row.data), Some(LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. })
            if is_preamble_application_notice_detail(detail))
        {
            return Err(unavailable(
                "Fork message cannot split a preamble application from its user input",
            )
            .into());
        }
        let mut steps = EventLoopSteps::new("fork-chat:project-source");
        let anchor = match (up_to_ordinal, prompted) {
            (None, false) => None,
            _ => {
                native_fork_anchor(&rows, source_view.content_start_ordinal, signal, &mut steps)
                    .await?
            }
        };
        if let Some((_, expected_anchor)) = required_point {
            if source
                .agent_session_id
                .as_ref()
                .is_none_or(|id| id.is_empty())
            {
                return Err(native_point_refused(
                    ErrorCode::NATIVE_SESSION_NOT_FOUND,
                    "The source chat has no native session to fork",
                )
                .into());
            }
            if anchor.is_none_or(|anchor| anchor.ordinal != expected_anchor) {
                return Err(stale_native_point().into());
            }
        }
        let source_affinity = {
            let mut snapshot = source.clone();
            snapshot.thinking_mode = source_thinking_mode;
            snapshot
        };
        let locked_project = approval.map(|approval| LockedForkProject {
            approval,
            source_chat_id,
            source_epoch: &source.agent_ownership_epoch,
            source_chat_script_permissions: &source.chat_script_permissions,
        });
        let approved_source = if let Some(project) = &locked_project {
            project
                .check(&self.registry, signal, Some(project.approval.deadline))
                .await?;
            let mut approved = source.clone();
            approved.project_path.clone_from(&project.approval.approved);
            Some(approved)
        } else {
            None
        };
        let source = approved_source.as_ref().unwrap_or(source);
        let prompted = prompted && !requires_materialization;
        let mut native = None;
        let mut cleanup = None;
        let mut deferred_native_fork = None;
        if source
            .agent_session_id
            .as_ref()
            .is_some_and(|id| !id.is_empty())
            && (up_to_ordinal.is_none() || anchor.is_some())
        {
            let prompted_tip_meta = if prompted && up_to_ordinal.is_none() {
                anchor
                    .filter(|row| !matches!(row.data, LedgerRowData::UserInput { .. }))
                    .and_then(|row| row.provider_meta.clone())
            } else {
                None
            };
            let point = up_to_ordinal.map(|ordinal| ForkSessionPoint {
                ordinal,
                at_user_input: anchor
                    .is_some_and(|row| matches!(row.data, LedgerRowData::UserInput { .. })),
                provider_meta: anchor.and_then(|row| row.provider_meta.as_ref()),
            });
            let request = ForkSessionRequest {
                expected_project_path,
                source,
                source_chat_id,
                target_chat_id,
                point,
                prompted,
                prompted_tip_meta,
                signal,
            };
            if let Some(check) = authority {
                check()?;
            }
            match self.sessions.fork(request).await {
                Ok(Some(ForkedAgentSessionOutcome::Materialized {
                    session,
                    cleanup: owner,
                })) => {
                    native = Some(session);
                    cleanup = Some(*owner);
                }
                Ok(Some(ForkedAgentSessionOutcome::OnStart { .. })) if !prompted => {
                    return Err(native_point_refused(
                        ErrorCode::OPERATION_UNSUPPORTED,
                        "A deferred native fork requires an initial prompt",
                    )
                    .into());
                }
                Ok(Some(ForkedAgentSessionOutcome::OnStart { fork, scope })) => {
                    let plan = self.deferred_fork_plan(
                        DeferredForkSource {
                            scope,
                            snapshot: deferred_fork_source_affinity(&source_affinity),
                            chat_id: source_chat_id.clone(),
                            ledger_key: source_key.clone(),
                            watermark: selected.clone(),
                        },
                        up_to_ordinal.is_none(),
                        fork,
                    );
                    plan.check_admission().await?;
                    deferred_native_fork = Some(plan);
                }
                Ok(None) if required_point.is_some() => {
                    signal.check()?;
                    return Err(native_point_refused(
                        ErrorCode::OPERATION_UNSUPPORTED,
                        "The source agent cannot fork natively at this point",
                    )
                    .into());
                }
                Ok(Some(ForkedAgentSessionOutcome::Unmaterialized)) if !allow_handoff_fork => {
                    signal.check()?;
                    return Err(DomainError::new(ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED,
                        "The native fork is not materialized yet. Try again shortly or confirm a handoff fork.", 409, true).into());
                }
                Ok(_) => {}
                Err(error) if required_point.is_some() && reply_unknown(error.as_ref()) => {
                    return Err(Box::new(NativeForkMaterializationUnknown { source: error }));
                }
                Err(error) => {
                    signal.check()?;
                    if !allow_handoff_fork
                        || !as_domain_error(error.as_ref()).is_some_and(|error| {
                            error.code == ErrorCode::TRANSCRIPT_NOT_YET_PERSISTED
                        })
                    {
                        return Err(error);
                    }
                }
            }
        }
        if fidelity == ForkFidelity::RequiredNativeWhole
            && native.is_none()
            && deferred_native_fork.is_none()
        {
            signal.check()?;
            return Err(native_point_refused(
                ErrorCode::OPERATION_UNSUPPORTED,
                "The source chat cannot be forked natively",
            )
            .into());
        }
        if let Err(error) = signal
            .check()
            .and_then(|()| validate_seed_receipt(source, native.as_ref()))
        {
            return Err(self
                .discard_after_failure(error, cleanup.as_ref(), None, &fidelity)
                .await);
        }
        let collision =
            || -> Box<dyn Error> { format!("Chat ID collision: {target_chat_id}").into() };
        let target = async {
            if let Some(check) = authority {
                check()?;
            }
            if !self.registry.can_register_chat(
                target_chat_id,
                approval.and_then(|project| project.fence.child()),
            ) {
                return Err(collision());
            }
            let target = self.ledger.reserve_prospective_chat(target_chat_id).await?;
            if let Some(pin) = self.ledger.probe_existing_pinned(target.key()).await?
                && self
                    .ledger
                    .current_view_for_pin(target.key(), &pin)?
                    .is_some()
            {
                return Err(collision());
            }
            signal.check()?;
            Ok(target)
        }
        .await;
        let target = match target {
            Ok(target) => target,
            Err(error) => {
                return Err(self
                    .discard_after_failure(error, cleanup.as_ref(), None, &fidelity)
                    .await);
            }
        };
        let mut unmatched = Vec::new();
        let native_seed = if let Some(fork) = &cleanup {
            let history = async {
                let mut evidence = PreambleHistoryCollector::default();
                let first =
                    rows.partition_point(|row| row.ordinal < source_view.content_start_ordinal);
                for row in &rows[first..] {
                    signal.check()?;
                    evidence.add_row(row)?;
                    steps.next().await;
                }
                unmatched = evidence.finish()?;
                let seed = self
                    .sessions
                    .read_history(ForkNativeHistoryInput {
                        target_chat_id,
                        source_session: source,
                        fork,
                        signal,
                        preamble_evidence: &mut unmatched,
                    })
                    .await?;
                signal.check()?;
                Ok(seed)
            }
            .await;
            match history {
                Ok(seed) => seed,
                Err(error) => {
                    return Err(self
                        .discard_after_failure(error, cleanup.as_ref(), Some(signal), &fidelity)
                        .await);
                }
            }
        } else {
            None
        };
        let seed = async {
            let at = native
                .as_ref()
                .map(|_| to_iso_string(self.clock.now_ms()))
                .transpose()?;
            let source_rows = if native_seed.is_some() {
                &rows[..rows.partition_point(|row| row.ordinal < source_view.content_start_ordinal)]
            } else {
                &rows
            };
            let target_view_id = self.ledger.new_view_id()?;
            let split = if deferred_native_fork.is_some() {
                source_rows.partition_point(|row| row.ordinal < source_view.content_start_ordinal)
            } else {
                source_rows.len()
            };
            let mut frozen_copy = FrozenConversationDrafts::new(target_view_id.clone());
            for batch in source_rows[..split].chunks(64) {
                signal.check()?;
                for row in batch {
                    frozen_copy.push(row);
                }
                steps.next().await;
            }
            let current_binding_start = frozen_copy.next_ordinal();
            for batch in source_rows[split..].chunks(64) {
                signal.check()?;
                for row in batch {
                    if deferred_native_fork.is_some() {
                        frozen_copy.push_native(row);
                    } else {
                        frozen_copy.push(row);
                    }
                }
                steps.next().await;
            }
            let mut drafts = frozen_copy.into_drafts();
            let copied_rows = drafts.len();
            let content_start_ordinal = if deferred_native_fork.is_some() {
                current_binding_start
            } else {
                copied_rows as u64 + 1
            };
            if let (Some(native), Some(at)) = (&native, at) {
                drafts.push(LedgerRowDraft {
                    at,
                    provider_meta: retained_preamble_history_metadata(&unmatched),
                    data: LedgerRowData::Session {
                        detail: AgentEstablishedSession {
                            agent_session_id: native.agent_session_id.clone(),
                            native_session: native.native_session.clone(),
                            native_seed_receipt: native.native_seed_receipt.clone(),
                        },
                    },
                });
            }
            if let Some(native_seed) = native_seed {
                drafts.extend(native_seed);
            }
            let input = InitializeViewInput {
                view_id: Some(target_view_id),
                content_start_ordinal,
                rows: &drafts,
            };
            if let Some(plan) = &deferred_native_fork {
                plan.check_admission().await?;
            }
            signal.check()?;
            if !self.registry.can_register_chat(
                target_chat_id,
                approval.and_then(|project| project.fence.child()),
            ) {
                return Err(collision());
            }
            if let Some(check) = authority {
                check()?;
            }
            if self.ledger.capture_chat_key(source_chat_id)? != source_key
                || self
                    .ledger
                    .existing_current_view(source_chat_id)?
                    .as_ref()
                    .is_none_or(|view| view.view_id != source_view.view_id)
                || !self
                    .registry
                    .get_chat(source_chat_id)
                    .is_some_and(|current| {
                        current.agent_ownership_epoch == source.agent_ownership_epoch
                    })
            {
                return Err(unavailable("Source transcript changed while forking").into());
            }
            let result = self.ledger.seed_current_view(target.key(), input).await;
            if result.is_err()
                && let Err(cleanup) = self.ledger.delete_chat(target.key()).await
            {
                warn_seed_cleanup(target_chat_id, cleanup.as_ref());
            }
            Ok((result?, copied_rows))
        }
        .await;
        let (seeded, copied_rows) = match seed {
            Ok(seeded) => seeded,
            Err(error) => {
                return Err(self
                    .discard_after_failure(error, cleanup.as_ref(), None, &fidelity)
                    .await);
            }
        };
        let epoch = self
            .new_ownership_epoch
            .as_ref()
            .map_or_else(|| Uuid::new_v4().to_string(), |new| new());
        let mut entry = fork_entry(source, source_chat_id, &selected, native.as_ref(), epoch);
        if let Some(approval) = approval {
            if let Some(model) = &approval.child_model {
                entry.model.clone_from(model);
            }
            entry.script_permissions = source
                .script_permissions
                .intersect(&approval.script_permissions);
        }
        let binding = ForkChildBinding::capture(&entry);
        let entry = NewChatRegistryEntry {
            id: target_chat_id.clone(),
            entry,
        };
        let registered = self
            .register_seeded_fork(
                target.key(),
                &seeded.view_id,
                entry,
                signal,
                locked_project.as_ref(),
                authority,
            )
            .await;
        if let Err(failure) = registered {
            return Err(self
                .discard_after_failure(failure, cleanup.as_ref(), None, &fidelity)
                .await);
        }

        let rollback = self.rollback(target_chat_id, cleanup.clone());
        let activate = async {
            self.registry.flush().await?;
            signal.check()?;
            self.settings.ensure_in_normal(target_chat_id).await?;
            signal.check()?;
            inherit_chat_presentation(
                &self.registry,
                &self.settings,
                &self.metadata,
                target_chat_id,
                source_chat_id,
            )
            .await?;
            signal.check()
        }
        .await;
        if let Err(error) = activate {
            let failed = rollback.run().await;
            let error = signal.check().err().unwrap_or(error);
            return Err(match failed {
                Ok(()) => error,
                Err(failure) => {
                    let failure = ForkCleanupErrors {
                        message: format!("Failed to create and roll back fork {target_chat_id}"),
                        primary: error,
                        other: vec![failure],
                    };
                    match rollback.native.take() {
                        Some(native_cleanup) => Box::new(ForkCreationCleanupError {
                            failure,
                            native_cleanup,
                        }),
                        None => Box::new(failure),
                    }
                }
            });
        }
        create_logger("chats:fork").info(&format!("fork created: {source_chat_id} -> {target_chat_id}, copied {copied_rows} rows in {} ms", self.clock.now_ms() - started_at));
        Ok(ForkedChat {
            binding,
            source_chat_id: source_chat_id.clone(),
            chat_id: target_chat_id.clone(),
            agent_id: source.agent_id.clone(),
            agent_session_id: native.map(|session| session.agent_session_id),
            native_cleanup: cleanup,
            deferred_native_fork,
            rollback,
        })
    }

    pub(crate) fn deferred_fork_plan(
        &self,
        source: DeferredForkSource,
        whole: bool,
        fork: Opaque,
    ) -> NativeForkTurnPlan {
        let registry = self.registry.clone();
        let ledger = self.ledger.clone();
        let DeferredForkSource {
            scope,
            snapshot,
            chat_id,
            ledger_key,
            watermark,
        } = source;
        let deferred = DeferredNativeFork {
            fork,
            scope,
            source: snapshot.clone(),
            source_view_id: watermark.view_id.as_str().into(),
            source_ordinal: watermark.ordinal,
            whole,
        };
        let admission_probe = {
            let ledger = ledger.clone();
            let ledger_key = ledger_key.clone();
            Rc::new(
                move || -> LocalBoxFuture<'static, ExecutionOperationResult<()>> {
                    let ledger = ledger.clone();
                    let ledger_key = ledger_key.clone();
                    Box::pin(async move {
                        if whole && ledger.pin_installed(&ledger_key).is_err() {
                            drop(ledger.probe_existing_pinned(&ledger_key).await?);
                        }
                        Ok(())
                    })
                },
            )
        };
        NativeForkTurnPlan::new(
            deferred,
            Rc::new(move |phase| {
                let current = registry
                    .get_chat(&chat_id)
                    .filter(|current| match phase {
                        crate::session_types::ForkValidationPhase::Admission => {
                            same_fork_execution_affinity(&snapshot, current)
                        }
                        crate::session_types::ForkValidationPhase::Dispatch => {
                            same_fork_runtime_identity(&snapshot, current)
                        }
                    })
                    .ok_or_else(deferred_fork_source_changed)?;
                drop(current);
                check_deferred_source_view(&ledger, &chat_id, &ledger_key, &watermark)?;
                if phase == crate::session_types::ForkValidationPhase::Admission && whole {
                    let current_watermark = {
                        let _pin = ledger.pin_installed(&ledger_key)?;
                        ledger.high_watermark(&chat_id)?
                    };
                    if current_watermark != watermark {
                        return Err(deferred_fork_source_changed().into());
                    }
                }
                Ok(())
            }),
        )
        .with_admission_probe(admission_probe)
    }

    async fn register_seeded_fork(
        &self,
        key: &LedgerKey,
        view: &TranscriptViewId,
        entry: NewChatRegistryEntry,
        signal: TranscriptReadSignal<'_>,
        project: Option<&LockedForkProject<'_>>,
        authority: Option<&AssertAuthority>,
    ) -> ExecutionOperationResult<()> {
        let chat = entry.id.clone();
        let collision = || -> Box<dyn Error> { format!("Chat ID collision: {chat}").into() };
        let result = async {
            let pin = self
                .ledger
                .probe_existing_pinned(key)
                .await?
                .ok_or("Seeded fork target is no longer available")?;
            if let Some(project) = project {
                project.check(&self.registry, signal, None).await?;
            }
            signal.check()?;
            if let Some(check) = authority {
                check()?;
            }
            let child = project.and_then(|project| project.approval.fence.child());
            if !self.registry.can_register_chat(&chat, child) {
                return Err(collision());
            }
            if self
                .ledger
                .current_view_for_pin(key, &pin)?
                .as_ref()
                .is_none_or(|current| &current.view_id != view)
            {
                return Err("Seeded fork target changed before registration".into());
            }
            if self.ledger.register_chat_key(&chat)? != *key {
                return Err("Fork registration did not promote the seeded ledger".into());
            }
            if !self.registry.register_chat(entry, child)? {
                return Err(collision());
            }
            Ok(())
        }
        .await;
        if let Err(failure) = result {
            let failure = match self.ledger.delete_chat(key).await {
                Ok(()) => failure,
                Err(rollback) => Box::new(ForkCleanupErrors {
                    message: format!("Failed to roll back fork ledger {chat}"),
                    primary: failure,
                    other: vec![rollback],
                }),
            };
            return Err(failure);
        }
        Ok(())
    }

    async fn discard_after_failure(
        &self,
        error: Box<dyn Error>,
        cleanup: Option<&NativeForkCleanup>,
        signal: Option<TranscriptReadSignal<'_>>,
        fidelity: &ForkFidelity,
    ) -> Box<dyn Error> {
        let failure = match cleanup {
            Some(cleanup) => self.sessions.discard(cleanup).await.err(),
            None => None,
        };
        let error = signal
            .and_then(|signal| signal.check().err())
            .unwrap_or(error);
        let Some(failure) = failure else {
            return error;
        };
        let unresolved = Box::new(ForkCleanupErrors {
            message: error.to_string(),
            primary: error,
            other: vec![failure],
        });
        match fidelity {
            ForkFidelity::RequiredNativePoint { .. } => {
                Box::new(NativeForkMaterializationUnknown { source: unresolved })
            }
            ForkFidelity::Ordinary { .. } | ForkFidelity::RequiredNativeWhole => unresolved,
        }
    }

    pub(crate) fn rollback(
        &self,
        chat: &ChatId,
        native: Option<NativeForkCleanup>,
    ) -> ForkRollback {
        ForkRollback {
            chat: chat.clone(),
            registry: self.registry.clone(),
            settings: self.settings.clone(),
            ownership: self.ownership.clone(),
            sessions: self.sessions.clone(),
            native: RefCell::new(native),
        }
    }
}

pub(crate) struct ForkRollback {
    chat: ChatId,
    registry: Rc<ChatRegistry>,
    settings: Rc<SettingsStore>,
    ownership: Rc<AgentOwnershipJournal>,
    sessions: Rc<dyn ForkSessions>,
    native: RefCell<Option<NativeForkCleanup>>,
}

impl ForkRollback {
    pub(crate) async fn run(&self) -> ExecutionOperationResult<()> {
        let deletion = if self.registry.has_chat(&self.chat) {
            self.ownership.delete(&self.chat).await
        } else {
            Ok(())
        };
        if self.registry.has_chat(&self.chat) {
            return deletion;
        }
        let native = self.native.borrow().clone();
        let discard = match &native {
            Some(cleanup) => self.sessions.discard(cleanup).await,
            None => Ok(()),
        };
        if discard.is_ok() {
            self.native.take();
        }
        let (order, name) = futures::join!(
            self.settings.remove_from_all_order_lists(&self.chat),
            self.settings.remove_session_name(&self.chat)
        );
        for error in [order.err(), name.err()].into_iter().flatten() {
            create_logger("chats:fork").warn(&format!(
                "Failed to remove settings of rolled back fork {}: {error}",
                self.chat
            ));
        }
        ForkCleanupErrors::with_errors(
            format!("Failed to roll back fork {}", self.chat),
            [deletion.err(), discard.err()].into_iter().flatten(),
        )
    }
}

pub(crate) async fn inherit_chat_presentation(
    registry: &ChatRegistry,
    settings: &SettingsStore,
    metadata: &Rc<MetadataIndex>,
    chat: &ChatId,
    source: &ChatId,
) -> ExecutionOperationResult<()> {
    if let Some(meta) = metadata
        .get_chat_metadata(source)
        .filter(|meta| !meta.first_message.is_empty())
    {
        metadata.add_new_chat_metadata(chat, &meta.first_message)?;
    }
    settings
        .set_derived_session_name(
            chat,
            source,
            || registry.list_chat_ids(),
            |id, name| {
                let meta = metadata.get_chat_metadata(id);
                resolve_chat_title(name, meta.as_ref().map(|meta| meta.first_message.as_str()))
                    .to_owned()
            },
        )
        .await?;
    Ok(())
}

fn deferred_fork_source_changed() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_TRANSCRIPT_VIEW,
        "The fork source changed before its first turn started",
        409,
        false,
    )
}

fn deferred_fork_source_affinity(source: &ChatRegistryEntry) -> DeferredForkSourceAffinity {
    DeferredForkSourceAffinity::from_chat(source)
}

fn check_deferred_source_view(
    ledger: &TranscriptLedgerStore,
    chat_id: &ChatId,
    ledger_key: &LedgerKey,
    watermark: &TranscriptWatermark,
) -> ExecutionOperationResult<()> {
    if ledger.capture_chat_key(chat_id)? != *ledger_key {
        return Err(deferred_fork_source_changed().into());
    }
    let view = ledger
        .existing_current_view(chat_id)?
        .ok_or_else(deferred_fork_source_changed)?;
    if view.view_id.as_str() != watermark.view_id.as_str() {
        return Err(deferred_fork_source_changed().into());
    }
    Ok(())
}

fn same_fork_runtime_identity(
    snapshot: &DeferredForkSourceAffinity,
    current: &ChatRegistryEntry,
) -> bool {
    snapshot.agent_id == current.agent_id
        && snapshot.agent_ownership_epoch == current.agent_ownership_epoch
        && snapshot.executor_id == current.executor_id
        && snapshot.project_path == current.project_path
        && snapshot.agent_session_id == current.agent_session_id
        && snapshot.native_session == current.native_session
        && snapshot.native_seed_receipt == current.native_seed_receipt
}

fn same_fork_execution_affinity(
    snapshot: &DeferredForkSourceAffinity,
    current: &ChatRegistryEntry,
) -> bool {
    same_fork_runtime_identity(snapshot, current)
        && snapshot.model == current.model
        && snapshot.api_provider_id.as_deref() == current.api_provider_id.as_deref()
        && snapshot.model_endpoint_id.as_deref() == current.model_endpoint_id.as_deref()
        && snapshot.model_protocol == current.model_protocol
        && snapshot.permission_mode == current.permission_mode
        && snapshot.thinking_mode == current.thinking_mode
        && snapshot.script_permissions == current.script_permissions
        && snapshot.chat_script_permissions == current.chat_script_permissions
}

fn unavailable(message: &'static str) -> DomainError {
    DomainError::new(ErrorCode::TRANSCRIPT_UNAVAILABLE, message, 422, false)
}

fn reply_unknown(error: &(dyn Error + 'static)) -> bool {
    as_agent_integration_error(error)
        .is_some_and(|error| error.code == AgentIntegrationErrorCode::OUTCOME_UNKNOWN)
}

fn native_point_refused(code: ErrorCode, message: &'static str) -> DomainError {
    DomainError::new(code, message, 422, false)
}

fn stale_native_point() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_TRANSCRIPT_VIEW,
        "The fork checkpoint no longer names a native point in the source's current binding",
        409,
        false,
    )
}

async fn native_fork_anchor<'a>(
    rows: &'a [LedgerRow],
    start: u64,
    signal: TranscriptReadSignal<'_>,
    steps: &mut EventLoopSteps,
) -> ExecutionOperationResult<Option<&'a LedgerRow>> {
    for row in rows.iter().rev().take_while(|row| row.ordinal >= start) {
        signal.check()?;
        if is_conversational_ledger_row(row) {
            return Ok(Some(row));
        }
        steps.next().await;
    }
    Ok(None)
}

fn validate_seed_receipt(
    source: &ChatRegistryEntry,
    native: Option<&StartedAgentSession>,
) -> ExecutionOperationResult<()> {
    let Some(native) = native else { return Ok(()) };
    let Some(actual) = &native.native_seed_receipt else {
        return Ok(());
    };
    let Some(mut expected) = source.native_seed_receipt.clone() else {
        return Err("Forked agent returned an unexpected carried-context receipt".into());
    };
    expected
        .agent_session_id
        .clone_from(&native.agent_session_id);
    if &expected != actual {
        return Err("Forked agent returned an invalid carried-context receipt".into());
    }
    Ok(())
}

fn fork_entry(
    source: &ChatRegistryEntry,
    source_chat_id: &ChatId,
    selection: &TranscriptWatermark,
    native: Option<&StartedAgentSession>,
    epoch: String,
) -> ChatRegistryEntry {
    let boundary = create_preamble_boundary_binding(LifecyclePreambleBoundaryKind::Fork, epoch);
    ChatRegistryEntry {
        agent_session_id: native.map(|session| session.agent_session_id.clone()),
        native_session: native.and_then(|session| session.native_session.clone()),
        native_seed_receipt: native.and_then(|session| session.native_seed_receipt.clone()),
        agent_ownership_epoch: boundary.agent_ownership_epoch,
        pending_preamble_boundary: Some(boundary.pending_preamble_boundary),
        carry_over_segments: vec![],
        carry_over_migration_quarantine: None,
        parent_chat_id: None,
        script_launch: None,
        lineage: Some(ChatLineage {
            source_chat_id: source_chat_id.clone(),
            kind: ChatLineageKind::Fork,
            transcript_view_id: selection.view_id.as_str().into(),
            ordinal: selection.ordinal,
        }),
        preamble_selection: ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: source.preamble_selection.ordered_preamble_ids.clone(),
        },
        last_read_at: garcon_js::OptionalNullable::ABSENT,
        ..source.clone()
    }
}

#[cfg(test)]
mod whole_fork_tests {
    use super::*;
    #[tokio::test]
    async fn required_whole_fork_never_silently_seeds_a_handoff() {
        use tests::{ForkMode, TARGET, fixture};
        tokio::task::LocalSet::new()
            .run_until(async {
                for (mode, fidelity, succeeds) in [
                    (
                        ForkMode::Unsupported,
                        ForkFidelity::RequiredNativeWhole,
                        false,
                    ),
                    (
                        ForkMode::Unmaterialized,
                        ForkFidelity::RequiredNativeWhole,
                        false,
                    ),
                    (
                        ForkMode::Unsupported,
                        ForkFidelity::Ordinary {
                            allow_handoff_fork: true,
                        },
                        true,
                    ),
                    (ForkMode::Native, ForkFidelity::RequiredNativeWhole, true),
                ] {
                    let root = tempfile::tempdir().unwrap();
                    let (service, _, source) = fixture(root.path(), mode, true).await;
                    let target = ChatId::parse_str(TARGET).unwrap();
                    let token = tokio_util::sync::CancellationToken::new();
                    let result = service
                        .create(ForkChatInput {
                            source: &source.entry,
                            source_chat_id: &source.id,
                            target_chat_id: &target,
                            signal: TranscriptReadSignal::new(&token),
                            up_to_ordinal: None,
                            fidelity,
                        })
                        .await;
                    assert_eq!(result.is_ok(), succeeds);
                    assert_eq!(service.registry.has_chat(TARGET), succeeds);
                }
            })
            .await;
    }
}
