//! Ports `legacy/server/controller/chats/chat-row-service.ts`.

use std::{error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::{
    domain_error::{DomainError, TRANSCRIPT_UNAVAILABLE_MESSAGE},
    log::Logger,
};
use garcon_contract::{
    chat_row_contracts::{AddChatRowRequest, AddChatRowResponse, ChatRowTargetResponse},
    error_codes::ErrorCode,
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    errors::{LedgerError, safe_fence_diagnostic},
    store::TranscriptReadSignal,
    view_reader::TranscriptViewAdoption,
};
use tokio_util::sync::CancellationToken;

use crate::store::ChatRegistry;

#[async_trait(?Send)]
pub trait ChatRowAdmission {
    async fn add_row(
        &self,
        input: AddChatRowRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<AddChatRowResponse>;
}

pub struct ChatRowService {
    pub registry: Rc<ChatRegistry>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub admission: Rc<dyn ChatRowAdmission>,
    pub logger: Rc<dyn Logger>,
}

impl ChatRowService {
    pub async fn target(
        &self,
        chat_id: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<ChatRowTargetResponse> {
        self.require_chat(chat_id)?;
        let view = self
            .adoption
            .ensure(chat_id, Some(TranscriptReadSignal::new(signal)))
            .await
            .map_err(|error| self.map_transcript_error(error))?;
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
        self.admission
            .add_row(input, signal)
            .await
            .map_err(|error| self.map_transcript_error(error))
    }

    fn require_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        if !self.registry.has_chat(chat_id) {
            return Err(DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            )
            .into());
        }
        Ok(())
    }

    fn map_transcript_error(&self, error: Box<dyn Error>) -> Box<dyn Error> {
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
