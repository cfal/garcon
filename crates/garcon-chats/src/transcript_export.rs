mod data_url_redaction;
mod markdown;
#[cfg(test)]
mod tests;
pub(crate) mod values;
mod xml;

use std::{collections::HashMap, rc::Rc};

use garcon_base::{errors::DiagnosticError, task_worker::TaskFailure};
use garcon_contract::{
    chat_export_contracts::{
        TranscriptExportCategory, TranscriptExportFormat, TranscriptExportOmittedCount,
        TranscriptExportResponse,
    },
    chat_id::ChatId,
    chat_types::ChatMessage,
    command_output_projection::project_command_output,
    error_codes::ErrorCode,
    script::ScriptExportChatResult,
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::clock::{Clock, to_iso_string};
use garcon_ledger::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    export_fold::{TranscriptExportEntry, filter_transcript_export_entries, fold_rows_for_export},
    store::TranscriptReadSignal,
    view_reader::TranscriptViewReader,
};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    chat_list_projector::ChatListProjector,
    diagnostics::task_failure,
    transcript_rendering::{DocumentPageRequest, TranscriptRenderingWorker},
};

pub use data_url_redaction::redact_data_url;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptExportChatMetadata {
    pub id: ChatId,
    pub title: String,
    pub agent_id: String,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptExportDocumentRequest {
    pub chat: TranscriptExportChatMetadata,
    pub transcript_view_id: String,
    pub last_ordinal: u64,
    pub generated_at: String,
    pub format: TranscriptExportFormat,
    pub exclusions: Vec<TranscriptExportCategory>,
}

struct Document<'a> {
    chat: &'a TranscriptExportChatMetadata,
    omitted: &'a [TranscriptExportOmittedCount],
    entries: &'a [TranscriptExportEntry],
}

pub(super) fn render_stored_export(
    request: TranscriptExportDocumentRequest,
    stored: Vec<StoredLedgerRow>,
    token: &CancellationToken,
) -> Result<Vec<u8>, TaskFailure> {
    let response = render_export_response(request, stored, token)?;
    serde_json::to_vec(&response).map_err(|err| task_failure(&err))
}

pub(super) fn render_export_response(
    request: TranscriptExportDocumentRequest,
    stored: Vec<StoredLedgerRow>,
    token: &CancellationToken,
) -> Result<TranscriptExportResponse, TaskFailure> {
    let mut entries = Vec::with_capacity(stored.len());
    let mut stored = stored.into_iter();
    let mut batch = Vec::with_capacity(256);
    loop {
        check_cancelled(token)?;
        for row in stored.by_ref().take(256) {
            check_cancelled(token)?;
            batch.push(decode_stored_ledger_row(&row).map_err(|err| TaskFailure {
                message: err.to_string(),
                code: err.diagnostic_metadata().code.map(str::to_owned),
            })?);
        }
        if batch.is_empty() {
            break;
        }
        entries.extend(fold_rows_for_export(request.chat.id.as_str(), &batch));
        batch.clear();
    }
    let response = build_response(request, entries, token)?;
    check_cancelled(token)?;
    Ok(response)
}

fn build_response(
    request: TranscriptExportDocumentRequest,
    entries: Vec<TranscriptExportEntry>,
    token: &CancellationToken,
) -> Result<TranscriptExportResponse, TaskFailure> {
    let total_entry_count = entries.len() as u64;
    let projected = match request.format {
        TranscriptExportFormat::Markdown => projected_outputs(&entries, token)?,
        TranscriptExportFormat::Xml => HashMap::new(),
    };
    let filtered = filter_transcript_export_entries(entries, &request.exclusions);
    let model = Document {
        chat: &request.chat,
        omitted: &filtered.omitted,
        entries: &filtered.entries,
    };
    let document = match request.format {
        TranscriptExportFormat::Markdown => markdown::render(model, &projected, token)?,
        TranscriptExportFormat::Xml => xml::render(model, token)?,
    };
    Ok(TranscriptExportResponse {
        success: true,
        chat_id: request.chat.id,
        format: request.format,
        transcript_view_id: request.transcript_view_id,
        last_ordinal: request.last_ordinal,
        generated_at: request.generated_at,
        entry_count: filtered.entries.len() as u64,
        total_entry_count,
        exclusions: request.exclusions,
        omitted: filtered.omitted,
        document,
    })
}

fn projected_outputs(
    entries: &[TranscriptExportEntry],
    token: &CancellationToken,
) -> Result<HashMap<u64, ChatMessage>, TaskFailure> {
    let mut evidence = Vec::with_capacity(entries.len());
    for entry in entries {
        check_cancelled(token)?;
        let message = match entry {
            TranscriptExportEntry::Message { message, .. } => match message.as_ref() {
                ChatMessage::CommandOutput(_) | ChatMessage::CommandResult(_) => {
                    Some(message.as_ref().clone())
                }
                ChatMessage::Notice(notice)
                    if notice.detail == Some(TranscriptNoticeDetail::PublicationGap) =>
                {
                    Some(message.as_ref().clone())
                }
                _ => None,
            },
            TranscriptExportEntry::RunEnded { .. } => None,
        };
        evidence.push(message);
    }
    Ok(project_command_output(&evidence)
        .into_iter()
        .filter_map(|(index, output)| {
            let TranscriptExportEntry::Message { ordinal, .. } = entries[index] else {
                return None;
            };
            match output {
                std::borrow::Cow::Owned(output) => {
                    Some((ordinal, ChatMessage::CommandOutput(output)))
                }
                std::borrow::Cow::Borrowed(_) => None,
            }
        })
        .collect())
}

fn check_cancelled(token: &CancellationToken) -> Result<(), TaskFailure> {
    if token.is_cancelled() {
        return Err(TaskFailure::new(
            garcon_base::keyed_lock::LockAborted.to_string(),
        ));
    }
    Ok(())
}

pub struct TranscriptExportRequest {
    pub chat_id: ChatId,
    pub format: TranscriptExportFormat,
    pub exclusions: Vec<TranscriptExportCategory>,
}

pub struct TranscriptExportService {
    summaries: Rc<ChatListProjector>,
    transcripts: Rc<TranscriptViewReader>,
    rendering: Rc<TranscriptRenderingWorker>,
    clock: Rc<dyn Clock>,
}

impl TranscriptExportService {
    pub fn new(
        summaries: Rc<ChatListProjector>,
        transcripts: Rc<TranscriptViewReader>,
        rendering: Rc<TranscriptRenderingWorker>,
        clock: Rc<dyn Clock>,
    ) -> Self {
        Self {
            summaries,
            transcripts,
            rendering,
            clock,
        }
    }

    pub async fn export(
        &self,
        request: TranscriptExportRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<Vec<u8>> {
        self.render(request, None, signal, |input, rows| {
            self.rendering
                .render_transcript_export(input, rows, Some(signal))
        })
        .await
    }

    pub async fn export_for_file(
        &self,
        request: TranscriptExportRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<String> {
        self.render(request, None, signal, |input, rows| {
            self.rendering.document_file(input, rows, signal)
        })
        .await
    }

    pub async fn export_for_page(
        &self,
        request: TranscriptExportRequest,
        page: &DocumentPageRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<ScriptExportChatResult> {
        self.render(request, Some(page), signal, |input, rows| {
            self.rendering
                .document_page(page.clone(), input, rows, signal)
        })
        .await
    }

    async fn render<T, F: Future<Output = ExecutorResult<T>>>(
        &self,
        request: TranscriptExportRequest,
        page: Option<&DocumentPageRequest>,
        signal: &CancellationToken,
        project: impl FnOnce(TranscriptExportDocumentRequest, Vec<StoredLedgerRow>) -> F,
    ) -> ExecutorResult<T> {
        let summary = self
            .summaries
            .build_summary(&request.chat_id)?
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::SESSION_NOT_FOUND,
                    "Session not found",
                    404,
                    false,
                )
            })?;
        let chat = summary.chat.0;
        let chat = TranscriptExportChatMetadata {
            id: chat.id,
            title: chat.title,
            agent_id: chat.agent_id,
            model: chat.model,
        };
        with_document_snapshot(
            &self.transcripts,
            page,
            &request.chat_id,
            |snapshot| async move {
                project(
                    TranscriptExportDocumentRequest {
                        chat,
                        transcript_view_id: snapshot.transcript_view_id.as_str().to_owned(),
                        last_ordinal: snapshot.last_ordinal,
                        generated_at: to_iso_string(self.clock.now_ms())?,
                        format: request.format,
                        exclusions: request.exclusions,
                    },
                    snapshot.rows,
                )
                .await
            },
            signal,
        )
        .await
    }
}

pub(crate) async fn with_document_snapshot<T, Work>(
    reader: &TranscriptViewReader,
    page: Option<&DocumentPageRequest>,
    chat_id: &str,
    work: impl FnOnce(garcon_ledger::view_reader::StoredTranscriptSnapshot) -> Work,
    signal: &CancellationToken,
) -> ExecutorResult<T>
where
    Work: Future<Output = ExecutorResult<T>>,
{
    let caller = Some(TranscriptReadSignal::new(signal));
    match page {
        Some(page) => {
            reader
                .with_stored_snapshot_through(chat_id, page.through()?, work, caller)
                .await
        }
        None => reader.with_stored_snapshot(chat_id, work, caller).await,
    }
}
