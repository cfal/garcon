use async_trait::async_trait;
use futures::future::LocalBoxFuture;
use garcon_contract::{
    chat_view::{ResendCandidate, TranscriptPage, TranscriptReadPurpose},
    error_codes::ErrorCode,
    ticket_source_navigation::TicketSourceResolution,
    tickets::TicketSource,
    transcript_anchor_page::TranscriptAnchorRequest,
};
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use garcon_ledger::{
    presentation::PresentationAudience,
    store::{LedgerAdmissionError, LedgerKeyError, TranscriptReadSignal},
    view_reader::{HistoryPinError, HistoryReadResult, TranscriptAnchorRead, TranscriptViewReader},
};
use tokio_util::sync::CancellationToken;

pub type ResendCandidates = dyn Fn(&str) -> ExecutorResult<Vec<ResendCandidate>>;
pub type CaptureResendRead = dyn Fn(&str) -> HistoryReadResult<ResendRead>;
pub type ResendRead = Box<
    dyn FnOnce(
        String,
        CancellationToken,
    ) -> LocalBoxFuture<'static, HistoryReadResult<Vec<ResendCandidate>>>,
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
    ) -> HistoryReadResult<TranscriptPage>;

    #[expect(
        clippy::too_many_arguments,
        reason = "transcript page reads carry cursor, signal, purpose and presentation audience"
    )]
    async fn page_for_audience(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_transcript_view_id: Option<&str>,
        signal: &CancellationToken,
        purpose: Option<TranscriptReadPurpose>,
        _audience: PresentationAudience,
    ) -> HistoryReadResult<TranscriptPage> {
        self.page(
            chat_id,
            limit,
            before_ordinal,
            expected_transcript_view_id,
            signal,
            purpose,
        )
        .await
    }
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
    ) -> HistoryReadResult<TranscriptAnchorRead>;

    async fn anchor_page_for_audience(
        &self,
        request: &TranscriptAnchorRequest,
        signal: &CancellationToken,
        _audience: PresentationAudience,
    ) -> HistoryReadResult<TranscriptAnchorRead> {
        self.anchor_page(request, signal).await
    }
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
    ) -> HistoryReadResult<TranscriptPage> {
        self.page(
            chat_id,
            limit,
            before_ordinal,
            expected_transcript_view_id,
            Some(TranscriptReadSignal::new(signal)),
        )
        .await
    }

    async fn page_for_audience(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_transcript_view_id: Option<&str>,
        signal: &CancellationToken,
        _purpose: Option<TranscriptReadPurpose>,
        audience: PresentationAudience,
    ) -> HistoryReadResult<TranscriptPage> {
        self.page_with_audience(
            chat_id,
            limit,
            before_ordinal,
            expected_transcript_view_id,
            Some(TranscriptReadSignal::new(signal)),
            audience,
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
    ) -> HistoryReadResult<TranscriptAnchorRead> {
        self.anchor_page(request, Some(TranscriptReadSignal::new(signal)))
            .await
    }

    async fn anchor_page_for_audience(
        &self,
        request: &TranscriptAnchorRequest,
        signal: &CancellationToken,
        audience: PresentationAudience,
    ) -> HistoryReadResult<TranscriptAnchorRead> {
        self.anchor_page_with_audience(request, Some(TranscriptReadSignal::new(signal)), audience)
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
            .map_err(|error| ticket_source_error(error.into()))?;
        let pin = self
            .probe_existing_pinned(&key)
            .await
            .map_err(|error| ticket_source_error(error.into()))?;
        signal.check()?;
        let Some(_pin) = pin else {
            return Ok(TicketSourceResolution::OutcomeUnavailable {
                chat_id: source.chat_id.clone(),
            });
        };
        self.resolve_ticket_source(source, Some(signal))
    }
}

#[derive(Debug)]
enum TicketSourceRefusal {
    Key(LedgerKeyError),
    Pin(HistoryPinError),
}

impl TicketSourceRefusal {
    fn admission(&self) -> Option<LedgerAdmissionError> {
        match self {
            Self::Key(LedgerKeyError::Admission(admission)) => Some(*admission),
            Self::Key(LedgerKeyError::InvalidDirectoryName(_)) => None,
            Self::Pin(error) => error.admission(),
        }
    }
}

impl From<LedgerKeyError> for TicketSourceRefusal {
    fn from(error: LedgerKeyError) -> Self {
        Self::Key(error)
    }
}

impl From<HistoryPinError> for TicketSourceRefusal {
    fn from(error: HistoryPinError) -> Self {
        Self::Pin(error)
    }
}

impl From<TicketSourceRefusal> for Box<dyn std::error::Error> {
    fn from(refusal: TicketSourceRefusal) -> Self {
        match refusal {
            TicketSourceRefusal::Key(error) => error.into(),
            TicketSourceRefusal::Pin(error) => error.into(),
        }
    }
}

fn ticket_source_error(refusal: TicketSourceRefusal) -> Box<dyn std::error::Error> {
    match refusal.admission() {
        Some(LedgerAdmissionError::UnknownChat | LedgerAdmissionError::Retired) => {
            DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            )
            .into()
        }
        _ => refusal.into(),
    }
}

#[cfg(test)]
mod tests;
