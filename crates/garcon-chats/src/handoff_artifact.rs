pub mod model;
pub mod projection;
pub mod xml;

use std::rc::Rc;

use garcon_base::{
    errors::DiagnosticError,
    keyed_lock::LockAborted,
    task_worker::{TaskFailure, TaskWorkerResult},
};
use garcon_contract::{
    chat_handoff_artifact_contracts::{
        CHAT_HANDOFF_ARTIFACT_FOLD, CHAT_HANDOFF_ARTIFACT_GAP_UNIT,
        ChatHandoffArtifactExcludedEntryCount, ChatHandoffArtifactRequest,
        ChatHandoffArtifactResponse,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    handoff_sizing::{
        AgentSwitchContextWindowTokens, HANDOFF_CONTEXT_WINDOW_MAX_TOKENS,
        HANDOFF_CONTEXT_WINDOW_MIN_TOKENS,
    },
    script::ScriptExportChatResult,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::clock::{Clock, to_iso_string};
use garcon_ledger::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    export_fold::fold_rows_for_export,
    view_reader::TranscriptViewReader,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    chat_list_projector::ChatListProjector,
    token_fitting::client::TokenFittingWorker,
    transcript_export::{TranscriptExportChatMetadata, with_document_snapshot},
    transcript_rendering::{DocumentPageRequest, document_page::stale_document},
};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRenderRequest {
    pub chat: TranscriptExportChatMetadata,
    pub transcript_view_id: String,
    pub last_ordinal: u64,
    pub context_window_tokens: AgentSwitchContextWindowTokens,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedHandoffArtifact {
    pub transcript_view_id: String,
    pub last_ordinal: u64,
    pub context_window_tokens: AgentSwitchContextWindowTokens,
    pub usable_token_budget: u64,
    pub estimated_tokens: u64,
    pub source_entry_count: u64,
    pub eligible_entry_count: u64,
    pub excluded_entry_counts: Vec<ChatHandoffArtifactExcludedEntryCount>,
    pub included_entry_count: u64,
    pub budget_omitted_entry_count: u64,
    pub abridged_entry_count: u64,
    pub gap_count: u64,
    pub projection_truncated: bool,
    #[serde(skip)]
    pub document_code_units: u64,
    pub document: String,
    pub fit_correction_passes: u8,
    pub metadata_passes: u8,
}

impl RenderedHandoffArtifact {
    pub fn into_response(
        self,
        chat_id: ChatId,
        generated_at: String,
    ) -> ChatHandoffArtifactResponse {
        ChatHandoffArtifactResponse {
            success: true,
            chat_id,
            transcript_view_id: self.transcript_view_id,
            last_ordinal: self.last_ordinal,
            generated_at,
            context_window_tokens: self.context_window_tokens,
            usable_token_budget: self.usable_token_budget,
            estimated_tokens: self.estimated_tokens,
            fold: CHAT_HANDOFF_ARTIFACT_FOLD,
            gap_unit: CHAT_HANDOFF_ARTIFACT_GAP_UNIT,
            source_entry_count: self.source_entry_count,
            eligible_entry_count: self.eligible_entry_count,
            excluded_entry_counts: self.excluded_entry_counts,
            included_entry_count: self.included_entry_count,
            budget_omitted_entry_count: self.budget_omitted_entry_count,
            abridged_entry_count: self.abridged_entry_count,
            gap_count: self.gap_count,
            projection_truncated: self.projection_truncated,
            document_code_units: self.document_code_units,
            document: self.document,
        }
    }
}

pub(crate) fn render_stored_handoff(
    request: HandoffRenderRequest,
    rows: Vec<StoredLedgerRow>,
    stop: &CancellationToken,
) -> Result<Option<RenderedHandoffArtifact>, TaskFailure> {
    let mut decoded = Vec::with_capacity(rows.len());
    for row in rows {
        check_cancelled(stop)?;
        decoded.push(decode_stored_ledger_row(&row).map_err(|error| TaskFailure {
            message: error.to_string(),
            code: error.diagnostic_metadata().code.map(str::to_owned),
        })?);
    }
    let mut entries = Vec::with_capacity(decoded.len());
    for chunk in decoded.chunks(256) {
        check_cancelled(stop)?;
        entries.extend(fold_rows_for_export(request.chat.id.as_str(), chunk));
    }
    drop(decoded);
    let source = projection::fold_handoff_artifact_entries(&entries, stop)?;
    drop(entries);
    xml::render_fitted_handoff_artifact(request, source, stop)
}

fn check_cancelled(stop: &CancellationToken) -> Result<(), TaskFailure> {
    if stop.is_cancelled() {
        return Err(TaskFailure::new(LockAborted.to_string()));
    }
    Ok(())
}

pub struct HandoffArtifactService {
    summaries: Rc<ChatListProjector>,
    transcripts: Rc<TranscriptViewReader>,
    fitting: Rc<TokenFittingWorker>,
    clock: Rc<dyn Clock>,
}

impl HandoffArtifactService {
    pub fn new(
        summaries: Rc<ChatListProjector>,
        transcripts: Rc<TranscriptViewReader>,
        fitting: Rc<TokenFittingWorker>,
        clock: Rc<dyn Clock>,
    ) -> Self {
        Self {
            summaries,
            transcripts,
            fitting,
            clock,
        }
    }

    pub async fn create(
        &self,
        request: ChatHandoffArtifactRequest,
        signal: &CancellationToken,
    ) -> TaskWorkerResult<Vec<u8>> {
        self.render(request, None, signal, |response| async move {
            Ok(tokio::task::spawn_blocking(move || garcon_js::json::to_vec(&response)).await??)
        })
        .await
    }

    pub async fn create_for_file(
        &self,
        request: ChatHandoffArtifactRequest,
        signal: &CancellationToken,
    ) -> TaskWorkerResult<String> {
        self.render(request, None, signal, |response| async move {
            Ok(response.document)
        })
        .await
    }

    pub async fn create_for_page(
        &self,
        request: ChatHandoffArtifactRequest,
        page: &DocumentPageRequest,
        signal: &CancellationToken,
    ) -> TaskWorkerResult<ScriptExportChatResult> {
        let stop = signal.clone();
        self.render(request, Some(page), signal, |response| {
            let page = page.clone();
            async move {
                tokio::task::spawn_blocking(move || page.extract(response.into(), &stop))
                    .await??
                    .ok_or_else(|| stale_document().into())
            }
        })
        .await
    }

    async fn render<T, F: Future<Output = TaskWorkerResult<T>>>(
        &self,
        request: ChatHandoffArtifactRequest,
        page: Option<&DocumentPageRequest>,
        signal: &CancellationToken,
        project: impl FnOnce(ChatHandoffArtifactResponse) -> F,
    ) -> TaskWorkerResult<T> {
        if !(HANDOFF_CONTEXT_WINDOW_MIN_TOKENS..=HANDOFF_CONTEXT_WINDOW_MAX_TOKENS)
            .contains(&request.context_window_tokens)
        {
            return Err(
                DomainError::new_validation("Invalid handoff artifact context window").into(),
            );
        }
        let chat = self
            .summaries
            .build_summary(&request.chat_id)?
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::SESSION_NOT_FOUND,
                    "Session not found",
                    404,
                    false,
                )
            })?
            .chat
            .0;
        let id = request.chat_id.clone();
        let chat_id = request.chat_id;
        with_document_snapshot(
            &self.transcripts,
            page,
            id.as_str(),
            |snapshot| async move {
                let request = HandoffRenderRequest {
                    chat: TranscriptExportChatMetadata {
                        id: chat.id,
                        title: chat.title,
                        agent_id: chat.agent_id,
                        model: chat.model,
                    },
                    transcript_view_id: snapshot.transcript_view_id.as_str().to_owned(),
                    last_ordinal: snapshot.last_ordinal,
                    context_window_tokens: request.context_window_tokens,
                };
                let rendered = self
                    .fitting
                    .render_handoff_artifact(request, snapshot.rows, Some(signal))
                    .await?
                    .ok_or_else(|| {
                        DomainError::new_validation(
                            "The requested context window is too small for a handoff artifact",
                        )
                    })?;
                if signal.is_cancelled() {
                    return Err(LockAborted.into());
                }
                let response = rendered.into_response(chat_id, to_iso_string(self.clock.now_ms())?);
                project(response).await
            },
            signal,
        )
        .await
    }
}
