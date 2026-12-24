use std::{cell::Cell, error::Error, future::Future, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_base::{errors::NamedError, event_loop::EventLoopSteps};
use garcon_contract::js_safe_u64::JsSafeU64;
use garcon_contract::{
    chat_view::{
        CHAT_MESSAGES_MAX_LIMIT, TranscriptAppend, TranscriptMessage, TranscriptPage,
        TranscriptReplayResult,
    },
    error_codes::ErrorCode,
    ticket_source_navigation::TicketSourceResolution,
    tickets::TicketSource,
    transcript_anchor_page::{
        TranscriptAnchorDirection, TranscriptAnchorPageStatus, TranscriptAnchorRequest,
    },
};
use garcon_interface::domain_error::DomainError;
pub use garcon_interface::domain_error::TranscriptHistoryUnavailableError;
use garcon_js::Number;
use serde::Serialize;

use crate::{
    anchor_page::{AnchorScanInput, AnchorScanResult},
    codec::StoredLedgerRow,
    contracts::{TranscriptView, TranscriptViewId},
    errors::LedgerError,
    presentation::{
        PresentationAudience, ledger_row_to_message_for, ledger_rows_to_transcript_messages_for,
    },
    sqlite_operations::LedgerResult,
    store::{
        LedgerAdmissionError, LedgerKey, LedgerKeyError, LedgerPin, PinAcquireError,
        TranscriptLedgerStore, TranscriptReadSignal,
    },
};

mod history_error;
pub use history_error::{HistoryReadResult, TranscriptHistoryReadError};
mod shutdown;
use shutdown::ReadShutdown;

const MAX_STORED_SNAPSHOTS: usize = 4;

pub trait TranscriptViewAdoption {
    fn ensure<'a>(
        &'a self,
        key: &'a LedgerKey,
        signal: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, LedgerResult<TranscriptView>>;

    fn repair_pinned_existing(
        &self,
        _key: &LedgerKey,
        _pin: &LedgerPin,
        _expected_view_id: &TranscriptViewId,
    ) -> LedgerResult<()> {
        Err("Pinned session-cache repair is unavailable".into())
    }
}

pub struct TranscriptViewReader {
    store: Rc<TranscriptLedgerStore>,
    adoption: Rc<dyn TranscriptViewAdoption>,
    shutdown: ReadShutdown,
    stored_snapshots: Cell<usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptAnchorRead {
    pub start_ordinal: u64,
    pub end_ordinal: u64,
    pub anchors_remaining: u64,
    pub page_status: TranscriptAnchorPageStatus,
    pub direction: TranscriptAnchorDirection,
    pub transcript_view_id: TranscriptViewId,
    pub watermark_ordinal: u64,
    pub last_ordinal: u64,
    pub messages: Vec<TranscriptMessage>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredTranscriptSnapshot {
    pub transcript_view_id: TranscriptViewId,
    pub last_ordinal: u64,
    pub content_start_ordinal: u64,
    pub rows: Vec<StoredLedgerRow>,
}

#[derive(Debug)]
pub struct HistoryPinError(PinAcquireError);

impl HistoryPinError {
    pub fn admission(&self) -> Option<LedgerAdmissionError> {
        match &self.0 {
            PinAcquireError::Admission(admission) => Some(*admission),
            _ => None,
        }
    }
}

impl From<PinAcquireError> for HistoryPinError {
    fn from(error: PinAcquireError) -> Self {
        Self(error)
    }
}

impl From<HistoryPinError> for Box<dyn Error> {
    fn from(HistoryPinError(error): HistoryPinError) -> Self {
        match error {
            fenced @ PinAcquireError::Fenced { .. } => fenced_history_unavailable(fenced.into()),
            error => error.into(),
        }
    }
}

impl TranscriptViewReader {
    pub fn new(store: Rc<TranscriptLedgerStore>, adoption: Rc<dyn TranscriptViewAdoption>) -> Self {
        Self {
            store,
            adoption,
            shutdown: ReadShutdown::default(),
            stored_snapshots: Cell::new(0),
        }
    }

    pub fn close(&self) {
        self.shutdown.close();
    }

    pub fn capture_chat_key(&self, chat_id: &str) -> Result<LedgerKey, LedgerKeyError> {
        self.store.capture_chat_key(chat_id)
    }

    pub async fn probe_existing_pinned(
        &self,
        key: &LedgerKey,
    ) -> Result<Option<LedgerPin>, HistoryPinError> {
        let pin = self.store.probe_existing_pinned(key).await?;
        if let Some(pin) = &pin {
            self.store.prioritize_legacy_read(key, pin);
        }
        Ok(pin)
    }

    pub async fn pin_current_view(
        &self,
        key: &LedgerKey,
        view: &TranscriptViewId,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> HistoryReadResult<LedgerPin> {
        let chat_id = key.chat_id();
        let pin = self.probe_existing_pinned(key).await?;
        check_signal(signal).map_err(TranscriptHistoryReadError::Cancelled)?;
        let current = self.store.existing_current_view(chat_id)?;
        match (pin, current) {
            (Some(pin), Some(current)) => {
                assert_expected_view(chat_id, view.as_str(), &current.view_id)?;
                Ok(pin)
            }
            _ => Err(LedgerError::ViewNotInitialized {
                chat_id: chat_id.into(),
            }
            .into()),
        }
    }

    pub async fn page(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_view_id: Option<&str>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> HistoryReadResult<TranscriptPage> {
        self.page_with_audience(
            chat_id,
            limit,
            before_ordinal,
            expected_view_id,
            signal,
            PresentationAudience::Redacted,
        )
        .await
    }

    pub async fn page_with_audience(
        &self,
        chat_id: &str,
        limit: u64,
        before_ordinal: Option<u64>,
        expected_view_id: Option<&str>,
        signal: Option<TranscriptReadSignal<'_>>,
        audience: PresentationAudience,
    ) -> HistoryReadResult<TranscriptPage> {
        if !(1..=1000).contains(&limit) {
            return Err(type_error(
                "Transcript page limit must be between 1 and 1000",
            ));
        }
        if before_ordinal.is_some_and(|ordinal| JsSafeU64::new(ordinal).is_none() || ordinal == 0) {
            return Err(type_error(
                "Transcript page cursor must be a positive integer",
            ));
        }
        let key = self.capture_chat_key(chat_id)?;
        let view = self
            .adoption
            .ensure(&key, signal)
            .await
            .map_err(TranscriptHistoryReadError::from_adoption)?;
        if let Some(expected) = expected_view_id.filter(|expected| !expected.is_empty()) {
            assert_expected_view(chat_id, expected, &view.view_id)?;
        }
        let pin = self.pin_current_view(&key, &view.view_id, signal).await?;
        check_signal(signal).map_err(TranscriptHistoryReadError::Cancelled)?;
        self.store.read_pinned_transcript_page_for(
            &key,
            &pin,
            &view.view_id,
            limit,
            before_ordinal,
            audience,
        )
    }

    pub async fn replay(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        after_ordinal: u64,
        through_ordinal: Option<u64>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<TranscriptReplayResult> {
        self.replay_with_audience(
            chat_id,
            view_id,
            after_ordinal,
            through_ordinal,
            signal,
            PresentationAudience::Redacted,
        )
        .await
    }

    pub async fn replay_with_audience(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        after_ordinal: u64,
        through_ordinal: Option<u64>,
        signal: Option<TranscriptReadSignal<'_>>,
        audience: PresentationAudience,
    ) -> LedgerResult<TranscriptReplayResult> {
        let result = async {
            check_signal(signal)?;
            let key = self.capture_chat_key(chat_id)?;
            let view = self.adoption.ensure(&key, signal).await?;
            assert_expected_view(chat_id, view_id.as_str(), &view.view_id)?;
            let after = after_ordinal;
            if JsSafeU64::new(after).is_none() {
                return Err(invalid_replay(
                    "Transcript replay cursor must be a non-negative safe integer",
                ));
            }
            let _pin = self.pin_current_view(&key, view_id, signal).await?;
            let high = self.store.high_watermark(chat_id)?.ordinal;
            let through = through_ordinal.unwrap_or(high);
            if JsSafeU64::new(through).is_none() || through < after {
                return Err(invalid_replay(
                    "Transcript replay watermark must not precede its cursor",
                ));
            }
            if through > high {
                return Err(invalid_replay(
                    "Transcript replay watermark is ahead of the current view",
                ));
            }
            let rows = self.store.replay_rows(
                chat_id,
                view_id,
                after,
                through,
                CHAT_MESSAGES_MAX_LIMIT,
            )?;
            let next = rows.last().map_or(after, |row| row.ordinal);
            if next == after && after < through {
                return Err(named_error(
                    "Error",
                    "Transcript replay page did not advance its cursor",
                ));
            }
            Ok(TranscriptReplayResult {
                append: TranscriptAppend {
                    transcript_view_id: view_id.to_string(),
                    first_ordinal: Number((after + 1) as f64),
                    last_ordinal: Number(next as f64),
                    messages: ledger_rows_to_transcript_messages_for(chat_id, &rows, audience),
                },
                next_after_ordinal: Number(next as f64),
                through_ordinal: Number(through as f64),
                has_more: next < through,
            })
        }
        .await;
        result.map_err(translate_read_fence)
    }

    pub async fn anchor_page(
        &self,
        request: &TranscriptAnchorRequest,
        caller: Option<TranscriptReadSignal<'_>>,
    ) -> HistoryReadResult<TranscriptAnchorRead> {
        self.anchor_page_with_audience(request, caller, PresentationAudience::Redacted)
            .await
    }

    pub async fn anchor_page_with_audience(
        &self,
        request: &TranscriptAnchorRequest,
        caller: Option<TranscriptReadSignal<'_>>,
        audience: PresentationAudience,
    ) -> HistoryReadResult<TranscriptAnchorRead> {
        let read = self.shutdown.begin(caller);
        let abort_reason = || read.reason(caller);
        let signal = TranscriptReadSignal::with_reason(read.token(), &abort_reason);
        let chat_id = &request.chat_id;
        signal
            .check()
            .map_err(TranscriptHistoryReadError::Cancelled)?;
        let key = self.capture_chat_key(chat_id)?;
        let view = self
            .adoption
            .ensure(&key, Some(signal))
            .await
            .map_err(TranscriptHistoryReadError::from_adoption)?;
        let _pin = self
            .pin_current_view(&key, &view.view_id, Some(signal))
            .await?;
        let assert_current = || -> HistoryReadResult<()> {
            signal
                .check()
                .map_err(TranscriptHistoryReadError::Cancelled)?;
            let current = self.store.existing_current_view(chat_id)?.ok_or_else(|| {
                LedgerError::ViewNotInitialized {
                    chat_id: chat_id.clone(),
                }
            })?;
            assert_expected_view(chat_id, view.view_id.as_str(), &current.view_id)
                .map_err(Into::into)
        };
        assert_current()?;
        if let Some(expected) = request.transcript_view_id.as_deref() {
            assert_expected_view(chat_id, expected, &view.view_id)?;
        }
        let head = self.store.read_watermark(chat_id)?;
        assert_expected_view(chat_id, view.view_id.as_str(), &head.view_id)?;
        let watermark = request.watermark_ordinal.unwrap_or(head.ordinal);
        let backward = request.direction == TranscriptAnchorDirection::Backward;
        let cursor = request
            .cursor_ordinal
            .unwrap_or(if backward { watermark + 1 } else { 0 });
        if watermark > head.ordinal || cursor > head.ordinal + u64::from(backward) {
            return Err(DomainError::new(
                ErrorCode::TRANSCRIPT_CURSOR_AHEAD,
                "Transcript cursor is ahead of the current view",
                409,
                false,
            )
            .into());
        }
        let AnchorScanResult {
            rows,
            start_ordinal,
            end_ordinal,
            anchors_remaining,
            page_status,
        } = self
            .store
            .anchor_page(
                chat_id,
                &view.view_id,
                AnchorScanInput {
                    direction: request.direction,
                    cursor_ordinal: cursor,
                    watermark_ordinal: watermark,
                    anchors_remaining: request.anchors_remaining,
                },
                Some(signal),
            )
            .await?;
        assert_current()?;
        let mut steps = EventLoopSteps::new("anchor-window-projection");
        let mut messages = Vec::new();
        for row in rows {
            if let Some(message) = ledger_row_to_message_for(chat_id, &row, audience) {
                messages.push(TranscriptMessage {
                    ordinal: Number(row.ordinal as f64),
                    message,
                });
            }
            if steps.due() {
                steps.next().await;
                assert_current()?;
            }
        }
        Ok(TranscriptAnchorRead {
            start_ordinal,
            end_ordinal,
            anchors_remaining,
            page_status,
            direction: request.direction,
            transcript_view_id: view.view_id,
            watermark_ordinal: watermark,
            last_ordinal: head.ordinal,
            messages,
        })
    }

    pub async fn with_stored_snapshot<T, Work>(
        &self,
        chat_id: &str,
        work: impl FnOnce(StoredTranscriptSnapshot) -> Work,
        caller: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<T>
    where
        Work: Future<Output = LedgerResult<T>>,
    {
        self.with_stored_snapshot_through(chat_id, None, work, caller)
            .await
    }

    pub async fn with_stored_snapshot_through<T, Work>(
        &self,
        chat_id: &str,
        through: Option<(&str, u64)>,
        work: impl FnOnce(StoredTranscriptSnapshot) -> Work,
        caller: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<T>
    where
        Work: Future<Output = LedgerResult<T>>,
    {
        let read = self.shutdown.begin(caller);
        let abort_reason = || read.reason(caller);
        let signal = TranscriptReadSignal::with_reason(read.token(), &abort_reason);
        signal.check()?;
        let count = self.stored_snapshots.get();
        if count >= MAX_STORED_SNAPSHOTS {
            return Err(DomainError::new(
                ErrorCode::TRANSCRIPT_WORK_BUSY,
                "Transcript snapshot capacity is full. Try again later.",
                503,
                true,
            )
            .into());
        }
        self.stored_snapshots.set(count + 1);
        let _slot = SnapshotSlot(&self.stored_snapshots);
        let result = async {
            let key = self.capture_chat_key(chat_id)?;
            let view = self.adoption.ensure(&key, Some(signal)).await?;
            signal.check()?;
            let pin = self.probe_existing_pinned(&key).await?;
            signal.check()?;
            let _pin = pin.ok_or_else(|| LedgerError::ViewNotInitialized {
                chat_id: chat_id.into(),
            })?;
            let mut head = self.store.high_watermark(chat_id)?;
            let current = self.store.existing_current_view(chat_id)?;
            let Some(current) = current
                .filter(|current| current.view_id == view.view_id && head.view_id == view.view_id)
            else {
                return Err(DomainError::new(
                    ErrorCode::SOURCE_REVISION_CHANGED,
                    "Transcript view changed while capturing the snapshot",
                    409,
                    true,
                )
                .into());
            };
            if let Some((expected_view, ordinal)) = through {
                if expected_view != head.view_id.as_str() || ordinal > head.ordinal {
                    return Err(DomainError::new(
                        ErrorCode::STALE_TRANSCRIPT_VIEW,
                        "Transcript snapshot is no longer available",
                        409,
                        false,
                    )
                    .into());
                }
                head.ordinal = ordinal;
            }
            self.store
                .with_stored_rows_through(
                    chat_id,
                    &head,
                    |rows| {
                        work(StoredTranscriptSnapshot {
                            transcript_view_id: view.view_id,
                            last_ordinal: head.ordinal,
                            content_start_ordinal: current.content_start_ordinal,
                            rows,
                        })
                    },
                    Some(signal),
                )
                .await
        }
        .await;
        result.map_err(translate_read_fence)
    }

    pub fn resolve_ticket_source(
        &self,
        source: &TicketSource,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<TicketSourceResolution> {
        use TicketSourceResolution::*;
        let read = || {
            check_signal(signal)?;
            let chat_id = &source.chat_id;
            let Some(current) = self.store.existing_current_view(chat_id)? else {
                return Ok(OutcomeUnavailable {
                    chat_id: chat_id.clone(),
                });
            };
            if current.view_id.as_str() != source.transcript_view_id {
                return Ok(TranscriptReloaded {
                    chat_id: chat_id.clone(),
                });
            }
            let outcome =
                self.store
                    .ticket_outcome_ordinal(chat_id, &current.view_id, source.ordinal)?;
            Ok(match outcome {
                Some(ordinal) => Found {
                    target: TicketSource {
                        ordinal,
                        ..source.clone()
                    },
                },
                None => OutcomeUnavailable {
                    chat_id: chat_id.clone(),
                },
            })
        };
        read().map_err(translate_read_fence)
    }
}

impl TranscriptLedgerStore {
    pub fn read_pinned_transcript_page(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
        expected_view_id: &TranscriptViewId,
        limit: u64,
        before: Option<u64>,
    ) -> HistoryReadResult<TranscriptPage> {
        self.read_pinned_transcript_page_for(
            key,
            pin,
            expected_view_id,
            limit,
            before,
            PresentationAudience::Redacted,
        )
    }

    pub fn read_pinned_transcript_page_for(
        &self,
        key: &LedgerKey,
        pin: &LedgerPin,
        expected_view_id: &TranscriptViewId,
        limit: u64,
        before: Option<u64>,
        audience: PresentationAudience,
    ) -> HistoryReadResult<TranscriptPage> {
        let chat_id = key.chat_id();
        let current = self.current_view_for_pin(key, pin)?.ok_or_else(|| {
            LedgerError::ViewNotInitialized {
                chat_id: chat_id.into(),
            }
        })?;
        assert_expected_view(chat_id, expected_view_id.as_str(), &current.view_id)?;
        let high = self.read_watermark(chat_id)?.ordinal;
        let before = before.map_or(high + 1, |ordinal| ordinal.min(high + 1));
        let raw = self.page(chat_id, expected_view_id, limit, Some(before))?;
        let messages = ledger_rows_to_transcript_messages_for(chat_id, &raw.rows, audience);
        Ok(TranscriptPage {
            transcript_view_id: expected_view_id.to_string(),
            page_oldest_ordinal: messages.first().map_or(0, |entry| entry.ordinal.0 as u64),
            messages,
            last_ordinal: high,
            page_newest_ordinal: before - 1,
            next_before_ordinal: raw.next_before,
            has_more: raw.next_before.is_some(),
        })
    }
}

struct SnapshotSlot<'a>(&'a Cell<usize>);

impl Drop for SnapshotSlot<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

fn translate_read_fence(error: Box<dyn Error>) -> Box<dyn Error> {
    TranscriptHistoryReadError::from_adoption(error).into()
}

fn fenced_history_unavailable(fenced: Box<dyn Error>) -> Box<dyn Error> {
    TranscriptHistoryUnavailableError::new("LEDGER_FENCED", false, Some(fenced)).into()
}

fn assert_expected_view(
    chat_id: &str,
    expected: &str,
    actual: &TranscriptViewId,
) -> Result<(), LedgerError> {
    if expected != actual.as_str() {
        return Err(LedgerError::StaleView {
            chat_id: chat_id.into(),
            requested_view_id: expected.into(),
            current_view_id: actual.to_string(),
        });
    }
    Ok(())
}

fn check_signal(signal: Option<TranscriptReadSignal<'_>>) -> LedgerResult<()> {
    signal.map_or(Ok(()), TranscriptReadSignal::check)
}

fn invalid_replay(message: &str) -> Box<dyn Error> {
    LedgerError::InvalidReplayRequest(message.into()).into()
}

fn type_error(message: &str) -> TranscriptHistoryReadError {
    TranscriptHistoryReadError::Invalid(NamedError {
        name: "TypeError".into(),
        message: message.into(),
        code: None,
    })
}

fn named_error(name: &str, message: &str) -> Box<dyn Error> {
    NamedError {
        name: name.into(),
        message: message.into(),
        code: None,
    }
    .into()
}
