//! Ports the transcript read ports in `legacy/server/controller/chats/chat-message-reader.ts`.

use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_base::domain_error::DomainError;
use garcon_contract::{
    chat_view::{ResendCandidate, TranscriptPage, TranscriptReadPurpose},
    error_codes::ErrorCode,
    ticket_source_navigation::TicketSourceResolution,
    tickets::TicketSource,
    transcript_anchor_page::TranscriptAnchorRequest,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Number;
use garcon_ledger::{
    store::{LedgerAdmissionError, TranscriptReadSignal},
    view_reader::{TranscriptAnchorRead, TranscriptViewReader},
};
use tokio_util::sync::CancellationToken;

pub type ResendCandidates = dyn Fn(&str) -> ExecutorResult<Vec<ResendCandidate>>;
/// Captures the chat before the page read determines the expected view.
pub type CaptureResendRead = dyn Fn(&str) -> ExecutorResult<ResendRead>;
pub type ResendRead = Box<
    dyn FnOnce(
        String,
        CancellationToken,
    ) -> LocalBoxFuture<'static, ExecutorResult<Vec<ResendCandidate>>>,
>;

#[async_trait(?Send)]
pub trait TranscriptPageReader {
    async fn page(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_transcript_view_id: Option<&str>,
        signal: &CancellationToken,
        purpose: Option<TranscriptReadPurpose>,
    ) -> ExecutorResult<TranscriptPage>;
}

#[async_trait(?Send)]
pub trait TicketSourceReader {
    async fn resolve_ticket_source(
        &self,
        source: &TicketSource,
        signal: &CancellationToken,
    ) -> ExecutorResult<TicketSourceResolution>;
}

#[async_trait(?Send)]
pub trait TranscriptAnchorPageReader {
    async fn anchor_page(
        &self,
        request: &TranscriptAnchorRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptAnchorRead>;
}

#[async_trait(?Send)]
impl TranscriptPageReader for TranscriptViewReader {
    async fn page(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_transcript_view_id: Option<&str>,
        signal: &CancellationToken,
        _purpose: Option<TranscriptReadPurpose>,
    ) -> ExecutorResult<TranscriptPage> {
        self.page(
            chat_id,
            Number(limit as f64),
            before_ordinal.map(|ordinal| Number(ordinal as f64)),
            expected_transcript_view_id,
            Some(TranscriptReadSignal::new(signal)),
        )
        .await
    }
}

#[async_trait(?Send)]
impl TranscriptAnchorPageReader for TranscriptViewReader {
    async fn anchor_page(
        &self,
        request: &TranscriptAnchorRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<TranscriptAnchorRead> {
        let request = serde_json::to_value(request)?;
        self.anchor_page(&request, Some(TranscriptReadSignal::new(signal)))
            .await
    }
}

#[async_trait(?Send)]
impl TicketSourceReader for TranscriptViewReader {
    async fn resolve_ticket_source(
        &self,
        source: &TicketSource,
        signal: &CancellationToken,
    ) -> ExecutorResult<TicketSourceResolution> {
        let signal = TranscriptReadSignal::new(signal);
        signal.check()?;
        let key = self
            .capture_chat_key(&source.chat_id)
            .map_err(ticket_source_error)?;
        let Some(key) = key else {
            return self.resolve_ticket_source(source, Some(signal));
        };
        let pin = self
            .probe_existing_pinned(&key)
            .await
            .map_err(ticket_source_error)?;
        signal.check()?;
        let Some(_pin) = pin else {
            return Ok(TicketSourceResolution::OutcomeUnavailable {
                chat_id: source.chat_id.clone(),
            });
        };
        self.resolve_ticket_source(source, Some(signal))
    }
}

fn ticket_source_error(error: Box<dyn std::error::Error>) -> Box<dyn std::error::Error> {
    match error.downcast_ref() {
        Some(LedgerAdmissionError::UnknownChat | LedgerAdmissionError::Retired) => {
            DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            )
            .into()
        }
        _ => error,
    }
}
