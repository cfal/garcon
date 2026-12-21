use std::{error::Error, rc::Rc};

use garcon_base::{KeyedLock, keyed_lock::LockAborted, log::Logger};
use garcon_contract::{
    chat_row_contracts::{
        AddChatRowRequest, AddChatRowResponse, AddChatRowStatus, ChatRowCommandType,
        ChatRowTargetResponse,
    },
    cli_presentation::is_cli_presentation,
    error_codes::ErrorCode,
};
use garcon_interface::domain_error::{
    AssertAuthority, DomainError, TRANSCRIPT_UNAVAILABLE_MESSAGE,
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, TranscriptView, transcript_view_id},
    errors::{LedgerError, safe_fence_diagnostic},
    service::{AppendChatRowInput, TranscriptLedgerService},
    store::{LedgerAdmissionError, LedgerKey, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use tokio_util::sync::CancellationToken;

use crate::{agent_ownership_journal::AgentOwnershipJournal, store::ChatRegistry};

pub struct ChatRowService {
    pub registry: Rc<ChatRegistry>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub ownership_journal: Rc<AgentOwnershipJournal>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub logger: Rc<dyn Logger>,
}

impl ChatRowService {
    pub async fn target(
        &self,
        chat_id: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<ChatRowTargetResponse> {
        let (_, view) = self.adopt_view(chat_id, signal).await?;
        Ok(ChatRowTargetResponse {
            success: true,
            chat_id: chat_id.into(),
            transcript_view_id: view.view_id.to_string(),
        })
    }

    pub async fn add(
        &self,
        input: AddChatRowRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<AddChatRowResponse> {
        self.add_with_authority(input, signal, None).await
    }

    pub async fn add_with_authority(
        &self,
        input: AddChatRowRequest,
        signal: &CancellationToken,
        authority: Option<AssertAuthority>,
    ) -> ExecutorResult<AddChatRowResponse> {
        if let Some(check) = &authority {
            check()?;
        }
        let chat_id = input.chat_id.as_str();
        let (key, _) = self.adopt_view(chat_id, signal).await?;
        self.chat_mutation_lock
            .run_exclusive(
                &format!("chat:{chat_id}"),
                || async {
                    if let Some(check) = &authority {
                        check()?;
                    }
                    self.check_mutation(chat_id, signal)?;
                    let pin = self.ledger.probe_existing_writable_pinned(&key).await;
                    if let Some(check) = &authority {
                        check()?;
                    }
                    self.check_mutation(chat_id, signal)?;
                    let _pin = pin
                        .map_err(|error| self.map_transcript_error(error.into()))?
                        .ok_or_else(|| LedgerError::ViewNotInitialized {
                            chat_id: chat_id.into(),
                        })?;
                    let view_id = transcript_view_id(&input.transcript_view_id)?;
                    let result = self
                        .ledger
                        .append_chat_row(
                            chat_id,
                            AppendChatRowInput {
                                view_id: &view_id,
                                client_message_id: &input.client_message_id,
                                presentation: &input.presentation,
                                format: input.format,
                                disclosure: input.disclosure,
                                title: input.title.as_deref(),
                                content: &input.content,
                            },
                        )
                        .map_err(|error| self.map_transcript_error(error))?;
                    let LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::CliRow(detail),
                        ..
                    } = result.row.data
                    else {
                        unreachable!("non-CLI result of append_chat_row");
                    };
                    let presentation = is_cli_presentation(detail.presentation.as_value())
                        .expect("validated CLI row presentation");
                    Ok(AddChatRowResponse {
                        success: true,
                        command_type: ChatRowCommandType::ChatRowAdd,
                        client_request_id: input.client_request_id,
                        client_message_id: input.client_message_id,
                        chat_id: chat_id.into(),
                        transcript_view_id: result.row.view_id.to_string(),
                        ordinal: result.row.ordinal,
                        presentation,
                        format: detail.format,
                        disclosure: detail.disclosure,
                        status: if result.inserted {
                            AddChatRowStatus::Appended
                        } else {
                            AddChatRowStatus::Duplicate
                        },
                        timestamp: result.row.at,
                    })
                },
                None,
            )
            .await?
    }

    async fn adopt_view(
        &self,
        chat_id: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<(LedgerKey, TranscriptView)> {
        self.require_chat(chat_id)?;
        let key = self
            .ledger
            .capture_chat_key(chat_id)
            .map_err(|error| self.map_transcript_error(error.into()))?;
        let read_signal = Some(TranscriptReadSignal::new(signal));
        let adopted = self.adoption.ensure(&key, read_signal).await;
        self.require_chat(chat_id)?;
        let view = adopted.map_err(|error| self.map_transcript_error(error))?;
        Ok((key, view))
    }

    fn check_mutation(&self, chat_id: &str, signal: &CancellationToken) -> ExecutorResult<()> {
        self.require_chat(chat_id)?;
        if self.ownership_journal.has_pending(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        if signal.is_cancelled() {
            return Err(LockAborted.into());
        }
        Ok(())
    }

    fn require_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        if !self.registry.has_chat(chat_id) {
            return Err(Self::session_not_found().into());
        }
        Ok(())
    }

    fn session_not_found() -> DomainError {
        DomainError::new(
            ErrorCode::SESSION_NOT_FOUND,
            "Session not found",
            404,
            false,
        )
    }

    fn map_transcript_error(&self, error: Box<dyn Error>) -> Box<dyn Error> {
        if matches!(
            error.downcast_ref::<LedgerAdmissionError>(),
            Some(LedgerAdmissionError::Retired | LedgerAdmissionError::UnknownChat)
        ) {
            return Self::session_not_found().with_cause(error).into();
        }
        let mapped = match error.downcast_ref::<LedgerError>() {
            Some(LedgerError::StaleView { .. }) => DomainError::new(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The transcript changed before the row was added.",
                409,
                false,
            ),
            Some(LedgerError::SubmissionConflict { .. }) => DomainError::new(
                ErrorCode::IDEMPOTENCY_CONFLICT,
                "The row identity was already used for different content.",
                409,
                false,
            ),
            Some(LedgerError::Fenced { .. }) => {
                self.logger.warn(&format!(
                    "Chat row mutation encountered a fenced transcript ledger. {:?}",
                    safe_fence_diagnostic(error.as_ref()),
                ));
                DomainError::new(
                    ErrorCode::TRANSCRIPT_UNAVAILABLE,
                    TRANSCRIPT_UNAVAILABLE_MESSAGE,
                    422,
                    false,
                )
            }
            _ => return error,
        };
        mapped.with_cause(error).into()
    }
}

#[cfg(test)]
mod tests;
