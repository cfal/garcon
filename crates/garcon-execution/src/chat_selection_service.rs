use std::{error::Error, rc::Rc};

use garcon_base::{KeyedLock, event_loop::spawn_started};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    registry_contracts::ChatRegistryEntry,
    store::{
        ChatRegistry, ChatRegistryPatch, ReconciledDurability, RegistryDurability, RegistryError,
    },
};
use garcon_contract::{
    chat_id::ChatId,
    chat_preamble_selection_contracts::{
        ChatPreambleSelectionTargetResponse, PreambleSelectionCommittedState,
        PreambleSelectionPartialErrorBody, PreambleSelectionPartialErrorCode,
        PreambleSelectionUpdateStatus, UpdateChatPreambleSelectionRequest,
    },
    error_codes::ErrorCode,
    json::stable_json_stringify,
    preambles::{
        ChatPreambleSelection, PendingPreambleBoundary, PreambleId, PreambleSelectionProjection,
        PreamblesSnapshot,
    },
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{Clock, OptionalNullable, to_iso_string};
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerPreambleSelectionChangedNoticeDetail, LedgerRowData,
        TranscriptView,
    },
    errors::LedgerError,
    service::TranscriptLedgerService,
    store::{LedgerKey, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use garcon_stores::preambles::{
    selection::{
        assert_preamble_selection_composition, project_preamble_selection,
        resolve_preamble_selection, validate_selection_update,
    },
    store::PreambleStore,
};
use serde_json::json;
use tokio_util::task::TaskTracker;

use crate::types::ExecutionOperationResult;

#[cfg(test)]
mod tests;

pub struct ChatPreambleSelectionUpdateOutcome {
    pub status: PreambleSelectionUpdateStatus,
    pub mutation_revision: u64,
    pub notice_ordinal: Option<u64>,
    pub selection: ChatPreambleSelection,
    pub projection: PreambleSelectionProjection,
}

#[derive(Debug, thiserror::Error)]
#[error("{}", .0.message)]
pub struct ChatPreambleSelectionPartialError(pub PreambleSelectionPartialErrorBody);

impl ChatPreambleSelectionPartialError {
    fn new(
        state: PreambleSelectionCommittedState,
        message: &'static str,
        selection: Option<ChatPreambleSelection>,
    ) -> Self {
        let error_code = match state {
            PreambleSelectionCommittedState::Committed => {
                PreambleSelectionPartialErrorCode::NoticeFailed
            }
            PreambleSelectionCommittedState::Unknown => {
                PreambleSelectionPartialErrorCode::SaveUnknown
            }
        };
        Self(PreambleSelectionPartialErrorBody {
            success: false,
            error_code,
            message: message.into(),
            retryable: false,
            selection_committed: state,
            selection,
        })
    }
}

pub fn preamble_selection_partial<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a PreambleSelectionPartialErrorBody> {
    error
        .downcast_ref::<ChatPreambleSelectionPartialError>()
        .map(|partial| &partial.0)
}

pub type SelectionCommitted = dyn Fn(&ChatId, u64);

pub struct ChatPreambleSelectionServiceDeps {
    pub registry: Rc<ChatRegistry>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub preambles: Rc<PreambleStore>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub selection_admission_lock: Rc<KeyedLock>,
    pub on_selection_committed: Rc<SelectionCommitted>,
    pub clock: Rc<dyn Clock>,
}

pub struct ChatPreambleSelectionService {
    deps: ChatPreambleSelectionServiceDeps,
    writes: TaskTracker,
}

impl ChatPreambleSelectionService {
    pub fn new(deps: ChatPreambleSelectionServiceDeps) -> Rc<Self> {
        Rc::new(Self {
            deps,
            writes: TaskTracker::new(),
        })
    }

    pub async fn drain(&self) {
        self.writes.close();
        self.writes.wait().await;
    }

    pub async fn target(
        &self,
        chat_id: &ChatId,
        signal: TranscriptReadSignal<'_>,
    ) -> ExecutionOperationResult<ChatPreambleSelectionTargetResponse> {
        self.deps
            .chat_mutation_lock
            .run_exclusive(
                &format!("chat:{chat_id}"),
                || self.target_locked(chat_id, signal),
                None,
            )
            .await?
    }

    async fn target_locked(
        &self,
        chat_id: &ChatId,
        signal: TranscriptReadSignal<'_>,
    ) -> ExecutionOperationResult<ChatPreambleSelectionTargetResponse> {
        self.require_chat(chat_id)?;
        let key = self.deps.ledger.capture_chat_key(chat_id)?;
        let reconciliation = self
            .deps
            .registry
            .reconcile_unknown_durability(chat_id)
            .await;
        signal.check()?;
        match reconciliation {
            ReconciledDurability::StillUnknown => {
                return Err(ChatPreambleSelectionPartialError::new(
                    PreambleSelectionCommittedState::Unknown,
                    "The saved selection could not be confirmed yet. Refresh again before editing.",
                    None,
                )
                .into());
            }
            ReconciledDurability::Unavailable => return Err(not_found().into()),
            ReconciledDurability::Confirmed => {}
        }
        let view = self.view(&key, Some(signal)).await?;
        let session = self.require_chat(chat_id)?;
        let selection = session.preamble_selection;
        let projection = project_preamble_selection(
            &selection,
            &self.deps.preambles.snapshot(),
            &session.project_path,
            session.executor_id.as_deref(),
        );
        Ok(ChatPreambleSelectionTargetResponse {
            success: true,
            chat_id: chat_id.to_string(),
            transcript_view_id: view.view_id.to_string(),
            canonical_project_path: session.project_path,
            executor_id: session
                .executor_id
                .as_option()
                .cloned()
                .map(OptionalNullable::some)
                .unwrap_or(OptionalNullable::ABSENT),
            selection,
            projection,
        })
    }

    pub async fn update(
        self: &Rc<Self>,
        input: UpdateChatPreambleSelectionRequest,
    ) -> ExecutionOperationResult<ChatPreambleSelectionUpdateOutcome> {
        self.write(input.chat_id.clone(), async move |service| {
            service
                .update_locked(input, None, true)
                .await?
                .ok_or_else(|| "Missing selection outcome".into())
        })
        .await
    }

    pub async fn add(
        self: &Rc<Self>,
        chat: &ChatId,
        view: &str,
        ids: Vec<PreambleId>,
        notice: bool,
    ) -> ExecutionOperationResult<()> {
        let chat_id = chat.clone();
        let transcript_view_id = view.to_owned();
        self.write(chat.clone(), async move |service| {
            let session = service.require_chat(&chat_id)?;
            let mut ordered = session.preamble_selection.ordered_preamble_ids;
            let len = ordered.len();
            for id in ids {
                if !ordered
                    .iter()
                    .any(|current| current.split(':').next() == id.split(':').next())
                {
                    ordered.push(id);
                }
            }
            if ordered.len() == len {
                return Ok(());
            }
            let input = UpdateChatPreambleSelectionRequest {
                chat_id,
                transcript_view_id,
                client_message_id: uuid::Uuid::new_v4().to_string(),
                client_request_id: String::new(),
                expected_revision: session.preamble_selection.revision,
                ordered_preamble_ids: ordered,
            };
            service
                .update_locked(input, Some(len), notice)
                .await
                .map(drop)
        })
        .await
    }

    async fn write<T: 'static>(
        self: &Rc<Self>,
        chat: ChatId,
        change: impl AsyncFnOnce(Rc<Self>) -> ExecutionOperationResult<T> + 'static,
    ) -> ExecutionOperationResult<T> {
        let key = format!("chat:{chat}");
        let service = self.clone();
        spawn_started(self.writes.track_future(async move {
            service
                .deps
                .chat_mutation_lock
                .run_exclusive(
                    &key,
                    || async {
                        service
                            .deps
                            .selection_admission_lock
                            .run_exclusive(&key, || change(service.clone()), None)
                            .await?
                    },
                    None,
                )
                .await?
        }))
        .await?
    }

    async fn update_locked(
        &self,
        input: UpdateChatPreambleSelectionRequest,
        addition_start: Option<usize>,
        notice: bool,
    ) -> ExecutionOperationResult<Option<ChatPreambleSelectionUpdateOutcome>> {
        use PreambleSelectionUpdateStatus::{Duplicate, Unchanged, Updated};
        let chat_id = &input.chat_id;
        self.require_chat(chat_id)?;
        let key = self.deps.ledger.capture_chat_key(chat_id)?;
        let adopted = self.view(&key, None).await?;
        let _pin = self.deps.ledger.ensure_open_pinned(&key).await?;
        let session = self.require_chat(chat_id)?;
        let view = self
            .deps
            .transcripts
            .existing_current_view(chat_id)?
            .filter(|view| view.view_id == adopted.view_id)
            .ok_or_else(stale_view)?;
        if view.view_id.as_str() != input.transcript_view_id {
            return Err(stale_view().into());
        }
        if self.deps.ownership.has_pending(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        let fingerprint = stable_json_stringify(&json!({
            "chatId": chat_id,
            "expectedRevision": input.expected_revision,
            "orderedPreambleIds": input.ordered_preamble_ids,
            "transcriptViewId": input.transcript_view_id,
        }));
        if addition_start.is_none()
            && let Some(existing) = self.deps.transcripts.find_submission_row(
                chat_id,
                &view.view_id,
                &input.client_message_id,
            )?
        {
            let LedgerRowData::Notice {
                detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
                ..
            } = existing.data
            else {
                return Err(identity_conflict().into());
            };
            if existing.provider_meta.is_some() || detail.request_fingerprint != fingerprint {
                return Err(identity_conflict().into());
            }
            return Ok(Some(outcome(
                &session,
                &self.deps.preambles.snapshot(),
                Duplicate,
                detail.selection_revision,
                Some(existing.ordinal),
                session.preamble_selection.clone(),
            )));
        }
        if session.preamble_selection.revision != input.expected_revision {
            return Err(DomainError::new(
                ErrorCode::PREAMBLE_SELECTION_REVISION_CONFLICT,
                "The chat preamble selection changed in another client; refresh and try again.",
                409,
                true,
            )
            .into());
        }
        if session.preamble_selection.ordered_preamble_ids == input.ordered_preamble_ids {
            return Ok(Some(outcome(
                &session,
                &self.deps.preambles.snapshot(),
                Unchanged,
                input.expected_revision,
                None,
                session.preamble_selection.clone(),
            )));
        }
        let catalog = self.deps.preambles.snapshot();
        let selection = ChatPreambleSelection {
            revision: crate::preamble_selection::next_preamble_revision(input.expected_revision)?,
            ordered_preamble_ids: input.ordered_preamble_ids,
        };
        validate_selection_update(
            &selection,
            &session.preamble_selection.ordered_preamble_ids,
            &catalog,
            &session.project_path,
            session.executor_id.as_deref(),
        )?;
        let resolved = resolve_preamble_selection(
            &selection,
            &catalog,
            &session.project_path,
            session.executor_id.as_deref(),
        );
        if let Some(start) = addition_start
            && resolved
                .unavailable
                .iter()
                .any(|entry| selection.ordered_preamble_ids[start..].contains(&entry.id))
        {
            return Err(DomainError::new(
                ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
                "Requested preamble is missing or out of scope",
                422,
                false,
            )
            .into());
        }
        assert_preamble_selection_composition(chat_id, &resolved.eligible)?;
        let boundary = self.next_boundary(chat_id, &session, selection.revision)?;
        let patch = ChatRegistryPatch {
            preamble_selection: Some(selection.clone()),
            pending_preamble_boundary: Some(Some(boundary)),
            ..Default::default()
        };
        let update = match self.deps.registry.update_chat_phased(chat_id, patch).await {
            Ok(update) => update.ok_or_else(not_found)?,
            Err(RegistryError::DurabilityUnknown(_)) => return Err(ChatPreambleSelectionPartialError::new(
                PreambleSelectionCommittedState::Unknown,
                "The selection could not be saved because an earlier save has unconfirmed durability. Refresh and try again.",
                None,
            ).into()),
            Err(RegistryError::Domain(error)) => return Err(error.into()),
            Err(error) => return Err(error.into()),
        };
        if update.durability == RegistryDurability::Unknown {
            (self.deps.on_selection_committed)(chat_id, selection.revision);
            return Err(ChatPreambleSelectionPartialError::new(
                PreambleSelectionCommittedState::Unknown,
                "The selection was saved, but its durability could not be confirmed. Refresh before another edit.",
                Some(selection),
            ).into());
        }

        if !notice {
            (self.deps.on_selection_committed)(chat_id, selection.revision);
            return Ok(None);
        }
        let detail = LedgerPreambleSelectionChangedNoticeDetail {
            client_message_id: input.client_message_id,
            request_fingerprint: fingerprint,
            selection_revision: selection.revision,
            preambles: resolved
                .eligible
                .iter()
                .map(|entry| json!({"id": entry.id, "title": entry.definition.title}).into())
                .collect(),
        };
        let notice = (|| {
            let now = to_iso_string(self.deps.clock.now_ms())?;
            self.deps
                .ledger
                .append_selection_change_notice(chat_id, &view.view_id, &now, &detail)
        })();
        let notice = match notice {
            Ok(notice) => notice,
            Err(_) => {
                (self.deps.on_selection_committed)(chat_id, selection.revision);
                return Err(ChatPreambleSelectionPartialError::new(
                    PreambleSelectionCommittedState::Committed,
                    "The selection was saved, but its transcript notice could not be recorded.",
                    Some(selection),
                )
                .into());
            }
        };
        let mutation_revision = match &notice.row.data {
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
                ..
            } => detail.selection_revision,
            _ => return Err("Expected a preamble selection notice".into()),
        };
        Ok(addition_start.is_none().then(|| {
            outcome(
                &session,
                &catalog,
                if notice.inserted { Updated } else { Duplicate },
                mutation_revision,
                Some(notice.row.ordinal),
                selection,
            )
        }))
    }

    fn next_boundary(
        &self,
        chat: &ChatId,
        session: &ChatRegistryEntry,
        revision: u64,
    ) -> ExecutionOperationResult<PendingPreambleBoundary> {
        if let Some(boundary) = &session.pending_preamble_boundary
            && !matches!(boundary, PendingPreambleBoundary::SelectionChange { .. })
            && !self
                .deps
                .ledger
                .has_preamble_boundary_proof(chat, boundary)?
        {
            return Ok(boundary.clone());
        }
        Ok(PendingPreambleBoundary::SelectionChange {
            ownership_epoch: session.agent_ownership_epoch.clone(),
            selection_revision: revision,
        })
    }

    fn require_chat(&self, chat: &ChatId) -> Result<ChatRegistryEntry, DomainError> {
        self.deps.registry.get_chat(chat).ok_or_else(not_found)
    }

    async fn view(
        &self,
        key: &LedgerKey,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> ExecutionOperationResult<TranscriptView> {
        self.deps
            .adoption
            .ensure(key, signal)
            .await
            .map_err(|error| match error.downcast_ref::<LedgerError>() {
                Some(LedgerError::StaleView { .. }) => Box::new(stale_view()),
                Some(LedgerError::Fenced { .. }) => Box::new(DomainError::new(
                    ErrorCode::TRANSCRIPT_UNAVAILABLE,
                    "The transcript is unavailable.",
                    422,
                    false,
                )),
                _ => error,
            })
    }
}

fn outcome(
    session: &ChatRegistryEntry,
    catalog: &PreamblesSnapshot,
    status: PreambleSelectionUpdateStatus,
    mutation_revision: u64,
    notice_ordinal: Option<u64>,
    selection: ChatPreambleSelection,
) -> ChatPreambleSelectionUpdateOutcome {
    let projection = project_preamble_selection(
        &selection,
        catalog,
        &session.project_path,
        session.executor_id.as_deref(),
    );
    ChatPreambleSelectionUpdateOutcome {
        status,
        mutation_revision,
        notice_ordinal,
        selection,
        projection,
    }
}

fn not_found() -> DomainError {
    DomainError::new(
        ErrorCode::SESSION_NOT_FOUND,
        "Session not found",
        404,
        false,
    )
}

fn stale_view() -> DomainError {
    DomainError::new(
        ErrorCode::STALE_TRANSCRIPT_VIEW,
        "The transcript changed before the selection was saved.",
        409,
        false,
    )
}

fn identity_conflict() -> DomainError {
    DomainError::new(
        ErrorCode::IDEMPOTENCY_CONFLICT,
        "The selection notice identity was already used for a different request.",
        409,
        false,
    )
}
